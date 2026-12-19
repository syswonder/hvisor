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
// GICv3 List register management: virtual IRQ injection, guest SGI clearing,
// and the maintenance interrupt.
//
// IRQs that find no free List register are latched on the target vCPU:
// SGIs/PPIs/SPIs in `Vcpu.irq` (plus `hw_pending`), passthrough LPIs in
// `pending_msi_pt`. TODO: virtio-pci LPIs still use the per-pCPU
// `PENDING_VIRQS`; latch them in a per-vCPU `pending_msi_virt` instead.
use super::gicd::GICD_ICACTIVER;
use super::gich::{list_regs_num, write_lr, IchLr, ICH_HCR_UIE};
use super::gicr::{GICR_ICACTIVER, GICR_SGI_BASE};
use super::lpi::{pt_target_by_pintid, pt_target_by_slot};
use super::pending::PENDING_VIRQS;
use super::{gicv3_clear_pending_irqs, host_gicd_base, host_gicr_base};
use crate::arch::aarch64::sysreg::{read_sysreg, write_sysreg};
use crate::arch::cpu::this_cpu_id;
use crate::cpu_data::{this_cpu_data, Vcpu};
use crate::device::irqchip::{HwIntId, Injection, IntId, LpiId, Phys, SgiId, VIntId, Virt};
use bit_field::BitField;
use core::ptr::write_volatile;

pub fn flush_current_guest_irqs() {
    let cpu = this_cpu_data();
    if cpu.vcpu.state.is_stopped() {
        return;
    }
    let Some(zone) = &cpu.zone else {
        return;
    };
    let vcpu = &cpu.vcpu;
    let irq = &vcpu.irq;
    // Each source returns `true` when the List registers are full.
    let lr_full = irq.flush_pending_with(|irq_id| install_pending_guest_irq(vcpu, irq_id))
        || flush_pending_msi_pt(vcpu, zone.id())
        || flush_overflowed_virtio_lpis();
    if lr_full {
        enable_maintenance_interrupt(true);
    }
}

fn install_pending_guest_irq(vcpu: &Vcpu, irq_id: usize) -> bool {
    let hw = match IntId::try_from(irq_id) {
        Ok(IntId::Sgi(sgi)) => return try_install_irq(Injection::software(Virt::new(sgi).into())),
        Ok(IntId::Ppi(ppi)) => HwIntId::Ppi(ppi),
        Ok(IntId::Spi(spi)) => HwIntId::Spi(spi),
        // Returning `false` would mean "LR full" and rearm maintenance
        // forever, so drop it instead.
        Ok(IntId::Lpi(_)) | Err(_) => {
            warn!("dropping unexpected guest IRQ {}", irq_id);
            return true;
        }
    };
    let vid = Virt::new(hw);
    let is_hardware = vcpu.arch.hw_pending.test_and_clear(irq_id);
    let injection = if is_hardware {
        Injection::hardware(vid.identity())
    } else {
        Injection::software(vid.into())
    };
    if try_install_irq(injection) {
        return true;
    }
    if is_hardware {
        vcpu.arch.hw_pending.set(irq_id);
    }
    false
}

fn flush_pending_msi_pt(vcpu: &Vcpu, zone_id: usize) -> bool {
    let pending = &vcpu.arch.pending_msi_pt;
    while let Some(slot) = pending.claim_first() {
        // Skip a slot unmapped, or reassigned to another zone, after it was latched.
        let Some(target) = pt_target_by_slot(slot).filter(|t| t.zone_id == zone_id) else {
            continue;
        };
        if !try_install_irq(Injection::software(target.vintid.into())) {
            pending.set(slot);
            return true;
        }
    }
    false
}

fn flush_overflowed_virtio_lpis() -> bool {
    let pending = PENDING_VIRQS.get().unwrap();
    while let Some(lpi) = pending.fetch_irq() {
        if !try_install_irq(Injection::software(lpi.into())) {
            pending.add_irq(lpi);
            return true;
        }
    }
    false
}

fn try_install_irq(injection: Injection) -> bool {
    let vid = injection.vid();
    let is_hardware = injection.pid().is_some();
    let elsr = read_sysreg!(ich_elrsr_el2);
    let mut free_lr = None;
    for index in 0..list_regs_num() {
        if elsr.get_bit(index) {
            free_lr.get_or_insert(index);
            continue;
        }
        let mut lr = IchLr::read(index);
        if lr.vintid() != Some(vid) {
            continue;
        }
        if lr.is_hw() != is_hardware {
            // An INTID is either passthrough or emulated; this is a zone config error.
            warn!("INTID {} injected as both hardware and software", vid);
        } else if !is_hardware && !lr.is_pending() {
            // Active-only software LRs become pending; pending ones coalesce.
            lr.set_pending(true);
            lr.write(index);
        }
        return true;
    }
    let Some(index) = free_lr else {
        return false;
    };
    IchLr::new_pending(injection).write(index);
    true
}

/// Inject an IRQ into this pCPU's List registers; when they are full, latch it
/// on the vCPU and return `false`.
pub fn inject_irq(injection: Injection) -> bool {
    let vcpu = &this_cpu_data().vcpu;
    if try_install_irq(injection) {
        return true;
    }
    match injection {
        Injection::Software { vid } => match vid.lpi() {
            // Only virtio-pci injects LPIs here; passthrough LPIs come through
            // `gicv3_handle_irq_el1()`.
            Some(lpi) => {
                PENDING_VIRQS.get().unwrap().add_irq(lpi);
            }
            None => {
                vcpu.irq.set(vid.index());
            }
        },
        Injection::Physical { vid, .. } => {
            vcpu.arch.hw_pending.set(vid.index());
            vcpu.irq.set(vid.index());
        }
    }
    enable_maintenance_interrupt(true);
    false
}

pub(super) fn handle_passthrough_lpi(pintid: Phys<LpiId>) {
    let cpu = this_cpu_data();
    let vcpu = &cpu.vcpu;
    let zone_id = cpu.zone.as_ref().map(|zone| zone.id());
    let Some((slot, target)) = pt_target_by_pintid(pintid) else {
        warn!("dropping unmapped physical LPI {}", pintid);
        return;
    };
    if zone_id != Some(target.zone_id) {
        warn!(
            "dropping LPI {} of zone {} taken on CPU{}",
            pintid,
            target.zone_id,
            this_cpu_id()
        );
        return;
    }
    // LPIs have no active state to deactivate, so they use software LRs.
    if try_install_irq(Injection::software(target.vintid.into())) {
        return;
    }
    vcpu.arch.pending_msi_pt.set(slot);
    enable_maintenance_interrupt(true);
}

/// Clear this pCPU's List registers and `hw_pending`, deactivating their
/// physical interrupts.
pub fn discard_local_guest_irqs() {
    let vcpu = &this_cpu_data().vcpu;
    let elsr = read_sysreg!(ich_elrsr_el2);
    for index in 0..list_regs_num() {
        if elsr.get_bit(index) {
            continue;
        }
        if let Some(pid) = IchLr::read(index).pintid() {
            deactivate_physical_irq(pid);
        }
    }
    gicv3_clear_pending_irqs();
    enable_maintenance_interrupt(false);
    vcpu.arch.hw_pending.take_each(|irq_id| {
        vcpu.irq.clear(irq_id);
        if let Ok(vid) = Virt::<HwIntId>::try_from(irq_id) {
            deactivate_physical_irq(vid.identity());
        }
    });
    while PENDING_VIRQS.get().unwrap().fetch_irq().is_some() {}
}

// Clear the active state through the distributor or this pCPU's redistributor.
fn deactivate_physical_irq(pid: Phys<HwIntId>) {
    let reg = match pid.get() {
        HwIntId::Ppi(_) => host_gicr_base(this_cpu_id()) + GICR_SGI_BASE + GICR_ICACTIVER,
        HwIntId::Spi(spi) => host_gicd_base() + GICD_ICACTIVER + spi.index() / 32 * 4,
    };
    unsafe { write_volatile(reg as *mut u32, 1 << (pid.raw() % 32)) };
}

pub fn clear_guest_sgi(target_cpu: usize, sgi: Virt<SgiId>) -> bool {
    let target = crate::cpu_data::get_cpu_data(target_cpu);
    let control = target.ctrl_lock.lock();
    if !target.vcpu.irq.clear(sgi.index()) {
        return false;
    }
    drop(control);
    if target_cpu == this_cpu_id() {
        clear_lr_pending_irq(sgi.into());
    }
    true
}

pub(crate) fn clear_lr_pending_irq(vid: VIntId) {
    let elsr = read_sysreg!(ich_elrsr_el2);
    for index in 0..list_regs_num() {
        if elsr.get_bit(index) {
            continue;
        }
        let mut lr = IchLr::read(index);
        if lr.vintid() != Some(vid) || !lr.is_pending() {
            continue;
        }
        if lr.is_active() {
            lr.set_pending(false);
            lr.write(index);
        } else {
            write_lr(index, 0);
        }
    }
}

pub(crate) fn lr_pending_sgi_mask() -> u32 {
    let elsr = read_sysreg!(ich_elrsr_el2);
    let mut pending = 0u32;
    for index in 0..list_regs_num() {
        if elsr.get_bit(index) {
            continue;
        }
        let lr = IchLr::read(index);
        if let Some(sgi) = lr.vintid().and_then(VIntId::sgi) {
            if lr.is_pending() {
                pending.set_bit(sgi.index(), true);
            }
        }
    }
    pending
}

pub(super) fn handle_maintenance_interrupt() {
    trace!("handle_maintenance_interrupt");
    flush_current_guest_irqs();
    enable_maintenance_interrupt(has_pending_maintenance_work());
}

fn has_pending_maintenance_work() -> bool {
    let vcpu = &this_cpu_data().vcpu;
    vcpu.irq.has_pending_edges()
        || !vcpu.arch.pending_msi_pt.is_empty()
        || PENDING_VIRQS.get().unwrap().has_pending()
}

// Enable or disable an underflow maintenance interrupt.
fn enable_maintenance_interrupt(is_enable: bool) {
    trace!("enable_maintenance_interrupt, is_enable is {}", is_enable);
    let mut hcr = read_sysreg!(ich_hcr_el2);
    trace!("hcr is {}", hcr);
    if is_enable {
        hcr |= ICH_HCR_UIE;
    } else {
        hcr &= !ICH_HCR_UIE;
    }
    write_sysreg!(ich_hcr_el2, hcr);
}
