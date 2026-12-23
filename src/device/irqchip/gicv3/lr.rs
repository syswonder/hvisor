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
use crate::device::irqchip::{is_lpi, is_ppi, is_sgi, is_spi};
use bit_field::BitField;
use core::ptr::write_volatile;

pub const MAINTENANCE_INTERRUPT: u64 = 25;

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
    if is_sgi(irq_id) {
        return try_install_irq(irq_id, false);
    }
    if !is_ppi(irq_id) && !is_spi(irq_id) {
        // Returning `false` would mean "LR full" and rearm maintenance
        // forever, so drop it instead.
        warn!("dropping unexpected guest IRQ {}", irq_id);
        return true;
    }
    let is_hardware = vcpu.arch.hw_pending.test_and_clear(irq_id);
    if try_install_irq(irq_id, is_hardware) {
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
        if !try_install_irq(target.vintid, false) {
            pending.set(slot);
            return true;
        }
    }
    false
}

fn flush_overflowed_virtio_lpis() -> bool {
    let pending = PENDING_VIRQS.get().unwrap();
    while let Some((irq_id, _)) = pending.fetch_irq() {
        if !try_install_irq(irq_id, false) {
            pending.add_irq(irq_id, false);
            return true;
        }
    }
    false
}

fn try_install_irq(irq_id: usize, is_hardware: bool) -> bool {
    let elsr = read_sysreg!(ich_elrsr_el2);
    let mut free_lr = None;
    for index in 0..list_regs_num() {
        if elsr.get_bit(index) {
            free_lr.get_or_insert(index);
            continue;
        }
        let mut lr = IchLr::read(index);
        if lr.vintid() != irq_id {
            continue;
        }
        if lr.is_hw() != is_hardware {
            // An INTID is either passthrough or emulated; this is a zone config error.
            warn!("INTID {} injected as both hardware and software", irq_id);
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
    IchLr::new_pending(irq_id, is_hardware).write(index);
    true
}

/// Inject an IRQ into this pCPU's List registers; when they are full, latch it
/// on the vCPU and return `false`. `is_hardware` only marks physical PPIs/SPIs.
pub fn inject_irq(irq_id: usize, is_hardware: bool) -> bool {
    let vcpu = &this_cpu_data().vcpu;
    if try_install_irq(irq_id, is_hardware) {
        return true;
    }
    if is_lpi(irq_id) {
        // Only virtio-pci injects LPIs here; passthrough LPIs come through
        // `handle_physical_irq()`.
        PENDING_VIRQS.get().unwrap().add_irq(irq_id, false);
    } else {
        if is_hardware {
            vcpu.arch.hw_pending.set(irq_id);
        }
        vcpu.irq.set(irq_id);
    }
    enable_maintenance_interrupt(true);
    false
}

/// Deliver a physical PPI, SPI or passthrough LPI taken on this pCPU.
pub fn handle_physical_irq(irq_id: usize) {
    if is_lpi(irq_id) {
        handle_passthrough_lpi(irq_id);
    } else {
        inject_irq(irq_id, true);
    }
}

fn handle_passthrough_lpi(pintid: usize) {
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
    if try_install_irq(target.vintid, false) {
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
        let lr = IchLr::read(index);
        if !elsr.get_bit(index) && lr.is_hw() {
            deactivate_physical_irq(lr.pintid());
        }
    }
    gicv3_clear_pending_irqs();
    enable_maintenance_interrupt(false);
    vcpu.arch.hw_pending.take_each(|irq_id| {
        vcpu.irq.clear(irq_id);
        deactivate_physical_irq(irq_id);
    });
    while PENDING_VIRQS.get().unwrap().fetch_irq().is_some() {}
}

// Clear the active state through the distributor or this pCPU's redistributor.
fn deactivate_physical_irq(irq_id: usize) {
    let reg = if is_ppi(irq_id) {
        host_gicr_base(this_cpu_id()) + GICR_SGI_BASE + GICR_ICACTIVER
    } else if is_spi(irq_id) {
        host_gicd_base() + GICD_ICACTIVER + irq_id / 32 * 4
    } else {
        return;
    };
    unsafe { write_volatile(reg as *mut u32, 1 << (irq_id % 32)) };
}

pub fn clear_guest_sgi(target_cpu: usize, irq_id: usize) -> bool {
    if !is_sgi(irq_id) {
        return false;
    }
    let target = crate::cpu_data::get_cpu_data(target_cpu);
    let control = target.ctrl_lock.lock();
    if !target.vcpu.irq.clear(irq_id) {
        return false;
    }
    drop(control);
    if target_cpu == this_cpu_id() {
        clear_lr_pending_irq(irq_id);
    }
    true
}

pub(crate) fn clear_lr_pending_irq(irq_id: usize) {
    let elsr = read_sysreg!(ich_elrsr_el2);
    for index in 0..list_regs_num() {
        if elsr.get_bit(index) {
            continue;
        }
        let mut lr = IchLr::read(index);
        if lr.vintid() != irq_id || !lr.is_pending() {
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
        let irq_id = lr.vintid();
        if is_sgi(irq_id) && lr.is_pending() {
            pending.set_bit(irq_id, true);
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
