// Copyright (c) 2025 Syswonder
// hvisor is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//     http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND, EITHER
// EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT, MERCHANTABILITY OR
// FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.
//
// Syswonder Website:
//      https://www.syswonder.org
//
// Authors:
//
use super::gicd::GICD_LOCK;
use super::lpi::pt_pintids_by_vintid;
use super::lr::{clear_guest_sgi, lr_pending_sgi_mask, MAINTENANCE_INTERRUPT};
use super::CPU_UNUSED_GICR_BASE;
use crate::device::irqchip::is_spi;
use crate::device::irqchip::{GuestIrqSignal, PendingR0};
use crate::platform::BOARD_MPIDR_MAPPINGS;
use crate::{
    arch::zone::{GicConfig, HvArchZoneConfig},
    config::{BitmapWord, CONFIG_INTERRUPTS_BITMAP_BITS_PER_WORD, CONFIG_MAX_INTERRUPTS},
    consts::MAX_CPU_NUM,
    cpu_data::{get_cpu_data, this_zone},
    device::irqchip::gicv3::{
        gicd::*, gicr::*, gits::*, host_gicd_base, host_gicr_base, host_gits_base, PER_GICR_SIZE,
    },
    error::HvResult,
    hypercall::SGI_IPI_ID,
    memory::{mmio_perform_access, MMIOAccess},
    zone::{this_zone_id, Zone},
};
use alloc::sync::Arc;
use bit_field::BitField;

pub fn reg_range(base: usize, n: usize, size: usize) -> core::ops::Range<usize> {
    base..(base + n * size)
}

impl Zone {
    pub fn vgicv3_mmio_init(&mut self, arch: &HvArchZoneConfig) {
        let mut inner = self.write();
        match arch.gic_config {
            GicConfig::Gicv2(_) => {
                panic!("vgicv3_mmio_init: GICv2 is not supported in this function");
            }
            GicConfig::Gicv3(ref gicv3_config) => {
                // GICv3 specific initialization
                info!("Initializing GICv3 MMIO regions for zone {}", self.id());
                if gicv3_config.gicd_base == 0 || gicv3_config.gicr_base == 0 {
                    panic!("vgicv3_mmio_init: gicd_base or gicr_base is null");
                }

                inner.mmio_region_register(
                    gicv3_config.gicd_base as usize,
                    gicv3_config.gicd_size as usize,
                    vgicv3_dist_handler,
                    0,
                );
                inner.mmio_region_register(
                    gicv3_config.gits_base as usize,
                    gicv3_config.gits_size as usize,
                    vgicv3_its_handler,
                    0,
                );

                for cpu in 0..MAX_CPU_NUM {
                    let gicr_base = host_gicr_base(cpu);
                    info!(
                        "Registering GIC Redistributor region for CPU {} at {:#x?}",
                        cpu, gicr_base
                    );
                    inner.mmio_region_register(
                        gicr_base,
                        PER_GICR_SIZE,
                        vgicv3_redist_handler,
                        cpu,
                    );
                }

                for base in CPU_UNUSED_GICR_BASE.iter() {
                    let unused_gicr_base = base.clone();
                    debug!(
                        "Registering unused GIC Redistributor region at {:#x?}",
                        unused_gicr_base
                    );
                    inner.mmio_region_register(
                        unused_gicr_base,
                        PER_GICR_SIZE,
                        vgicv3_unused_redist_handler,
                        unused_gicr_base,
                    );
                }
            }
        }
    }

    pub fn irq_bitmap_init(&mut self, irqs_bitmap: &[BitmapWord]) {
        let mut inner = self.write();
        for i in 0..irqs_bitmap.len() {
            let word = irqs_bitmap[i];

            for j in 0..CONFIG_INTERRUPTS_BITMAP_BITS_PER_WORD {
                if ((word >> j) & 1) == 1 {
                    let irq_id = (i * CONFIG_INTERRUPTS_BITMAP_BITS_PER_WORD + j) as u32;
                    assert!(irq_id < (CONFIG_MAX_INTERRUPTS as u32));
                    let irq_index = irq_id / (CONFIG_INTERRUPTS_BITMAP_BITS_PER_WORD as u32);
                    let irq_bit = irq_id % (CONFIG_INTERRUPTS_BITMAP_BITS_PER_WORD as u32);
                    inner.irq_bitmap_mut()[irq_index as usize] |= 1 << irq_bit;
                }
            }
        }

        for (index, &word) in inner.irq_bitmap().iter().enumerate() {
            for bit_position in 0..CONFIG_INTERRUPTS_BITMAP_BITS_PER_WORD {
                if word & (1 << bit_position) != 0 {
                    let interrupt_number =
                        index * CONFIG_INTERRUPTS_BITMAP_BITS_PER_WORD + bit_position;
                    info!(
                        "Found interrupt in Zone {} irq_bitmap: {}",
                        self.id(),
                        interrupt_number
                    );
                }
            }
        }
    }
}

fn restrict_bitmask_access(
    mmio: &mut MMIOAccess,
    reg_index: usize,
    bits_per_irq: usize,
    is_poke: bool,
    gicd_base: usize,
) -> HvResult {
    let zone = this_zone();
    let zone_r = zone.read();
    let mut access_mask: usize = 0;
    /*
     * In order to avoid division, the number of bits per irq is limited
     * to powers of 2 for the moment.
     */
    let irqs_per_reg = 32 / bits_per_irq;
    let irq_bits = (1 << bits_per_irq) - 1;
    /* First, extract the first interrupt affected by this access */
    let first_irq = reg_index * irqs_per_reg;

    for irq in 0..irqs_per_reg {
        if zone_r.irq_in_zone((first_irq + irq) as _) {
            trace!("restrict visit irq {}", first_irq + irq);
            access_mask |= irq_bits << (irq * bits_per_irq);
        }
    }

    if !mmio.is_write {
        /* Restrict the read value */
        mmio_perform_access(gicd_base, mmio);
        mmio.value &= access_mask;
        return Ok(());
    }

    if !is_poke {
        /*
         * Modify the existing value of this register by first reading
         * it into mmio->value
         * Relies on a spinlock since we need two mmio accesses.
         */
        let access_val = mmio.value;

        let _lock = GICD_LOCK.lock();

        mmio.is_write = false;
        mmio_perform_access(gicd_base, mmio);

        mmio.is_write = true;
        mmio.value &= !access_mask;
        mmio.value |= access_val & access_mask;
        mmio_perform_access(gicd_base, mmio);

        // drop lock automatically here
    } else {
        mmio.value &= access_mask;
        mmio_perform_access(gicd_base, mmio);
    }
    Ok(())
}

pub fn vgicv3_unused_redist_handler(mmio: &mut MMIOAccess, base: usize) -> HvResult {
    mmio_perform_access(base, mmio);
    HvResult::Ok(())
}

pub fn vgicv3_redist_handler(mmio: &mut MMIOAccess, cpu: usize) -> HvResult {
    trace!("gicr({}) mmio = {:#x?}", cpu, mmio);
    let gicr_base = host_gicr_base(cpu);
    match mmio.address {
        GICR_CTLR => {
            if get_cpu_data(cpu).zone.is_none() {
                if !mmio.is_write {
                    mmio_perform_access(gicr_base, mmio);
                }
            } else if Arc::ptr_eq(&this_zone(), get_cpu_data(cpu).zone.as_ref().unwrap()) {
                mmio_perform_access(gicr_base, mmio);
            } else {
                if !mmio.is_write {
                    mmio_perform_access(gicr_base, mmio);
                }
            }
        }
        reg if reg == GICR_TYPER || reg == GICR_TYPER + 0x4 => {
            // For aarch32 guest, the access to GICR_TYPER will be split into two parts.
            // Many GIC supports 32-bit access to GICR_TYPER twice.
            mmio_perform_access(gicr_base, mmio);
            let max_mpidr = BOARD_MPIDR_MAPPINGS.iter().max().copied().unwrap_or(0);
            let current_mpidr = BOARD_MPIDR_MAPPINGS[cpu];
            if current_mpidr == max_mpidr && reg == GICR_TYPER {
                mmio.value |= GICR_TYPER_LAST;
            }
        }
        GICR_IIDR | 0xffd0..=0xfffc => {
            // Read-only registers that might be used by a zone to find the redistributor corresponding to a CPU. Keep them accessible.
            mmio_perform_access(gicr_base, mmio);
        }
        GICR_PENDBASER => {
            // every redist have its own pending tbl
            mmio_perform_access(gicr_base, mmio);
            if mmio.is_write {
                trace!("write pending tbl base : 0x{:x}", mmio.value);
            } else {
                trace!("read pending tbl base : 0x{:x}", mmio.value);
            }
        }
        GICR_PROPBASER => {
            // all the redist share one prop tbl
            // mmio_perform_access(gicr_base, mmio);
            if mmio.is_write {
                set_prop_baser(mmio.value);
                trace!("write prop tbl base : 0x{:x}!", mmio.value);
            } else {
                mmio.value = read_prop_baser();
                trace!("read prop tbl base : 0x{:x}", mmio.value);
            }
        }
        GICR_SYNCR => {
            mmio.value = 0;
        }
        reg if reg == GICR_SETLPIR || reg == GICR_CLRLPIR => {
            // The guest names its vINTID; the physical LPIs are hvisor's.
            if mmio.is_write {
                let vintid = (mmio.value & 0xffffffff) as usize;
                for pintid in pt_pintids_by_vintid(this_zone_id(), vintid) {
                    mmio.value = pintid;
                    mmio_perform_access(gicr_base, mmio);
                }
            } else {
                mmio_perform_access(gicr_base, mmio);
            }
        }
        GICR_INVALLR => {
            mmio_perform_access(gicr_base, mmio);
        }
        GICR_INVLPIR => {
            // Presume that this write is to enable an LPI.
            // Or we need to check all the proptbl created by vm.
            let vintid = (mmio.value & 0xffffffff) as usize;
            for pintid in pt_pintids_by_vintid(this_zone_id(), vintid) {
                enable_one_lpi(pintid);
            }
        }
        reg if reg == GICR_STATUSR
            || reg == GICR_WAKER
            || reg == GICR_SGI_BASE + GICR_ISENABLER
            || reg == GICR_SGI_BASE + GICR_ICENABLER
            || reg == GICR_SGI_BASE + GICR_ISPENDR
            || reg == GICR_SGI_BASE + GICR_ICPENDR
            || reg == GICR_SGI_BASE + GICR_ISACTIVER
            || reg == GICR_SGI_BASE + GICR_ICACTIVER
            || reg_range(GICR_SGI_BASE + GICR_IPRIORITYR, 8, 4).contains(&reg)
            || reg_range(GICR_SGI_BASE + GICR_ICFGR, 2, 4).contains(&reg) =>
        {
            if Arc::ptr_eq(&this_zone(), get_cpu_data(cpu).zone.as_ref().unwrap()) {
                // avoid linux disable maintenance interrupt
                if reg == GICR_SGI_BASE + GICR_ICENABLER {
                    mmio.value &= !(1 << MAINTENANCE_INTERRUPT);
                    mmio.value &= !(1 << SGI_IPI_ID);
                }

                let is_sgi_set_pending = reg == GICR_SGI_BASE + GICR_ISPENDR;
                let is_sgi_clear_pending = reg == GICR_SGI_BASE + GICR_ICPENDR;
                if is_sgi_set_pending || is_sgi_clear_pending {
                    // GICR_ISPENDR0/ICPENDR0 only support aligned 32-bit
                    // accesses; others would misplace the SGI/PPI split.
                    if mmio.size != 4 || mmio.address % 4 != 0 {
                        warn!(
                            "ignore unsupported GICR SGI pending access at {:#x} with size {}",
                            mmio.address, mmio.size
                        );
                        if !mmio.is_write {
                            mmio.value = 0;
                        }
                        return HvResult::Ok(());
                    }
                    if mmio.is_write {
                        let mut reg = PendingR0::from_raw(mmio.value as u32);
                        let sgis = reg.sgis();
                        for irq_id in 0..crate::device::irqchip::SGIS_NUM {
                            if !sgis.get_bit(irq_id) {
                                continue;
                            }
                            if is_sgi_set_pending {
                                crate::device::irqchip::post_guest_irq(
                                    cpu,
                                    irq_id,
                                    None,
                                    GuestIrqSignal::Edge,
                                );
                            } else {
                                clear_guest_sgi(cpu, irq_id);
                            }
                        }
                        // Preserve physical PPI writes in bits 16..31 only.
                        reg.set_sgis(0);
                        mmio.value = reg.raw() as usize;
                        mmio_perform_access(gicr_base, mmio);
                    } else {
                        mmio_perform_access(gicr_base, mmio);
                        let mut sgis = get_cpu_data(cpu)
                            .vcpu
                            .irq
                            .pending_mask(0, crate::device::irqchip::SGIS_NUM)
                            as u32;
                        if cpu == crate::arch::cpu::this_cpu_id() {
                            sgis |= lr_pending_sgi_mask();
                        }
                        let mut reg = PendingR0::from_raw(mmio.value as u32);
                        reg.set_sgis(sgis as u16);
                        mmio.value = reg.raw() as usize;
                    }
                    return HvResult::Ok(());
                }
                // ignore access to foreign redistributors
                mmio_perform_access(gicr_base, mmio);
            } else {
                trace!("*** gicv3_gicr_mmio_handler: ignore access to foreign redistributors ***");
            }
        }
        _ => {}
    }
    HvResult::Ok(())
}

// The return value should be the register value to be read.
fn vgicv3_handle_irq_ops(mmio: &mut MMIOAccess, irq: u32) -> HvResult {
    let zone = this_zone();
    let zone_r = zone.read();

    if !is_spi(irq as usize) || !zone_r.irq_in_zone(irq) {
        debug!(
            "gicd-mmio: skip irq {} access, reg = {:#x?}",
            irq, mmio.address
        );
        return Ok(());
    }

    mmio_perform_access(host_gicd_base(), mmio);

    Ok(())
}

fn vgicv3_dist_misc_access(mmio: &mut MMIOAccess, gicd_base: usize) -> HvResult {
    let reg = mmio.address;
    if reg_range(GICDV3_PIDR0, 4, 4).contains(&reg)
        || reg_range(GICDV3_PIDR4, 4, 4).contains(&reg)
        || reg_range(GICDV3_CIDR0, 4, 4).contains(&reg)
        || reg == GICD_CTLR
        || reg == GICD_TYPER
        || reg == GICD_IIDR
        || reg == GICD_TYPER2
    {
        if !mmio.is_write {
            // ignore write
            mmio_perform_access(gicd_base, mmio);
        }
    } else {
        todo!("vgicv3_dist_misc_access: MMIO.Address = {:#x?}", reg)
    }

    Ok(())
}

pub fn vgicv3_dist_handler(mmio: &mut MMIOAccess, _arg: usize) -> HvResult {
    trace!("gicd mmio = {:#x?}", mmio);
    let gicd_base = host_gicd_base();
    let reg = mmio.address;

    match reg {
        reg if reg_range(GICD_IROUTER, 1024, 8).contains(&reg) => {
            let irq = (reg - GICD_IROUTER) as u32 / 8;

            #[cfg(all(dwc_pcie, dwc_msi))]
            {
                // For zone0, the domainmsiinfo is empty, but it will always register the interrupt to cpu0
                // So this remap operation is needed for other zones
                if mmio.is_write && crate::pci::dwc_msi::is_dwc_msi_hwirq(irq) {
                    info!("remap dwc msi hwirq {} to cpu0!", irq);
                    mmio.value = 0;
                }
            }

            vgicv3_handle_irq_ops(mmio, irq)
        }
        reg if reg_range(GICD_ITARGETSR, 1024, 1).contains(&reg) => {
            vgicv3_handle_irq_ops(mmio, (reg - GICD_ITARGETSR) as u32)
        }
        reg if reg_range(GICD_ICENABLER, 32, 4).contains(&reg)
            || reg_range(GICD_ISENABLER, 32, 4).contains(&reg)
            || reg_range(GICD_ICPENDR, 32, 4).contains(&reg)
            || reg_range(GICD_ISPENDR, 32, 4).contains(&reg)
            || reg_range(GICD_ICACTIVER, 32, 4).contains(&reg)
            || reg_range(GICD_ISACTIVER, 32, 4).contains(&reg) =>
        {
            restrict_bitmask_access(mmio, (reg & 0x7f) / 4, 1, true, gicd_base)
        }
        reg if reg_range(GICD_IGROUPR, 32, 4).contains(&reg) => {
            restrict_bitmask_access(mmio, (reg & 0x7f) / 4, 1, false, gicd_base)
        }
        reg if reg_range(GICD_ICFGR, 64, 4).contains(&reg) => {
            restrict_bitmask_access(mmio, (reg & 0xff) / 4, 2, false, gicd_base)
        }
        reg if reg_range(GICD_IPRIORITYR, 255, 4).contains(&reg) => {
            restrict_bitmask_access(mmio, (reg & 0x3ff) / 4, 8, false, gicd_base)
        }
        reg if reg_range(GICD_IGRPMODR, 32, 4).contains(&reg) => {
            // GICD_IGRPMODR is not supported in hvisor because it is used for secure state.
            warn!(
                "GICD_IGRPMODR is not supported in hvisor, reg = {:#x?}",
                reg
            );
            Ok(())
        }
        _ => vgicv3_dist_misc_access(mmio, gicd_base),
    }
}

pub fn vgicv3_its_handler(mmio: &mut MMIOAccess, _arg: usize) -> HvResult {
    let gits_base = host_gits_base();
    let reg = mmio.address;
    let zone_id = this_zone_id();

    match reg {
        GITS_CTRL => {
            mmio_perform_access(gits_base, mmio);
        }
        GITS_CBASER => {
            if mmio.is_write {
                set_cbaser(mmio.value, zone_id);
            } else {
                mmio.value = read_cbaser(zone_id);
            }
        }
        // v_dt_addr + 0x10000000;
        GITS_BASER => {
            if mmio.is_write {
                set_dt_baser(mmio.value, zone_id);
                if zone_id == 0 {
                    let v_dt_addr = mmio.value & 0xfff_fff_fff_000usize;
                    let phys_dt_trans =
                        unsafe { this_zone().read().gpm().page_table_query(v_dt_addr) };
                    match phys_dt_trans {
                        Ok(p) => {
                            mmio.value &= !0xfff_fff_fff_000usize;
                            mmio.value |= p.0 as usize;
                        }
                        _ => {}
                    }
                    mmio_perform_access(gits_base, mmio);
                }
            } else {
                mmio.value = read_dt_baser(zone_id);
            }
        }
        GITS_COLLECTION_BASER => {
            if mmio.is_write {
                set_ct_baser(mmio.value, zone_id);
                if zone_id == 0 {
                    let v_ct_addr = mmio.value & 0xfff_fff_fff_000usize;
                    let phys_ct_trans =
                        unsafe { this_zone().read().gpm().page_table_query(v_ct_addr) };
                    match phys_ct_trans {
                        Ok(p) => {
                            mmio.value &= !0xfff_fff_fff_000usize;
                            mmio.value |= p.0 as usize;
                        }
                        _ => {}
                    }
                    mmio_perform_access(gits_base, mmio);
                }
            } else {
                mmio.value = read_ct_baser(zone_id);
            }
        }
        GITS_CWRITER => {
            if mmio.is_write {
                set_cwriter(mmio.value, zone_id);
            } else {
                mmio.value = read_cwriter(zone_id);
            }
        }
        GITS_CREADR => {
            mmio.value = read_creadr(zone_id);
        }
        GITS_TYPER => {
            mmio_perform_access(gits_base, mmio);
        }
        _ => {
            mmio_perform_access(gits_base, mmio);
            if mmio.is_write {
                debug!(
                    "write GITS offset: {:#x}, 0x{:016x}",
                    mmio.address, mmio.value
                );
            } else {
                debug!(
                    "read GITS offset: {:#x}, 0x{:016x}",
                    mmio.address, mmio.value
                );
            }
        }
    }
    Ok(())
}
