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
// GICH List register management: virtual IRQ injection, guest SGI source
// tracking, and the maintenance interrupt.
use crate::arch::cpu::this_cpu_id;
use crate::cpu_data::this_cpu_data;
use crate::device::irqchip::gicv2::gicd::GICD;
use crate::device::irqchip::gicv2::gich::{
    GicHypervisorInterface, GichLr, GICH, GICV2_GICH_HCR_UIE,
};
use crate::device::irqchip::{is_ppi, is_sgi, is_spi, SGIS_NUM};
use bit_field::BitField;
use core::sync::atomic::Ordering;

pub const MAINTENANCE_INTERRUPT: u64 = 25;

pub fn flush_current_guest_irqs() {
    let cpu = this_cpu_data();
    if cpu.vcpu.state.is_stopped() || cpu.zone.is_none() {
        return;
    }
    let irq = &cpu.vcpu.irq;
    if irq.flush_pending_with(|irq_id| install_pending_guest_irq(cpu, irq_id)) {
        change_underflow_maintenance(true);
    }
}

fn install_pending_guest_irq(cpu: &crate::cpu_data::PerCpu, irq_id: usize) -> bool {
    if is_ppi(irq_id) || is_spi(irq_id) {
        let hw_pending = &cpu.vcpu.arch.hw_pending;
        let is_hardware = hw_pending.test_and_clear(irq_id);
        if try_install_irq(irq_id, is_hardware) {
            return true;
        }
        if is_hardware {
            hw_pending.set(irq_id);
        }
        return false;
    }
    if !is_sgi(irq_id) {
        // Returning `false` would mean "LR full" and rearm maintenance
        // forever, so drop it instead.
        warn!("dropping unexpected guest IRQ {}", irq_id);
        return true;
    }
    let sources = &cpu.vcpu.arch.sgi_source[irq_id];
    let source_cpu = sources.load(Ordering::Acquire).trailing_zeros() as usize;
    if source_cpu >= 8 {
        // Every source was cleared after the SGI was posted.
        return true;
    }
    let source_bit = 1u8 << source_cpu;
    sources.fetch_and(!source_bit, Ordering::AcqRel);
    match try_install_software_sgi(irq_id, source_cpu) {
        SgiInstall::Installed => {
            if sources.load(Ordering::Acquire) != 0 {
                cpu.vcpu.irq.set(irq_id);
            }
            true
        }
        SgiInstall::Deferred => {
            // The source stays in `sgi_source`; EOI maintenance reposts it.
            sources.fetch_or(source_bit, Ordering::AcqRel);
            true
        }
        SgiInstall::NoFreeLr => {
            sources.fetch_or(source_bit, Ordering::AcqRel);
            false
        }
    }
}

enum SgiInstall {
    Installed,
    // Another source of the same SGI occupies an LR; EOI maintenance was
    // requested on that LR.
    Deferred,
    NoFreeLr,
}

// Install one SGI source into the local LRs.
//
// GICv2 requires every valid LR of a virtual CPU interface to have a unique
// VirtualID, so the same SGI from another source cannot get its own LR. That
// source waits for the guest to deactivate the current LR, which raises an EOI
// maintenance interrupt because of `GICH_LR.EOI`.
fn try_install_software_sgi(irq_id: usize, source_cpu: usize) -> SgiInstall {
    let gich = GICH.get().unwrap();
    let empty_lrs = empty_lr_mask(gich);
    let mut free_lr = None;
    for index in 0..=gich.get_lr_num() as usize {
        if empty_lrs.get_bit(index) {
            free_lr.get_or_insert(index);
            continue;
        }
        let mut lr = GichLr::read(index);
        if lr.vintid() != irq_id {
            continue;
        }
        if lr.source_cpu() == source_cpu {
            lr.set_pending(true);
            lr.write(index);
            return SgiInstall::Installed;
        }
        lr.set_eoi(true);
        lr.write(index);
        return SgiInstall::Deferred;
    }
    let Some(index) = free_lr else {
        return SgiInstall::NoFreeLr;
    };
    GichLr::new_pending_sgi(irq_id, source_cpu).write(index);
    SgiInstall::Installed
}

// Install a PPI or SPI; LRs of the same VirtualID coalesce as for SGIs.
fn try_install_irq(irq_id: usize, is_hardware: bool) -> bool {
    let gich = GICH.get().unwrap();
    let empty_lrs = empty_lr_mask(gich);
    let mut free_lr = None;
    for index in 0..=gich.get_lr_num() as usize {
        if empty_lrs.get_bit(index) {
            free_lr.get_or_insert(index);
            continue;
        }
        let mut lr = GichLr::read(index);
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
    GichLr::new_pending(irq_id, is_hardware).write(index);
    true
}

/// Inject an IRQ into this pCPU's List registers; when they are full, latch it
/// on the vCPU and return `false`. `is_hardware` only marks physical PPIs/SPIs.
pub fn inject_irq(irq_id: usize, is_hardware: bool) -> bool {
    if try_install_irq(irq_id, is_hardware) {
        return true;
    }
    let vcpu = &this_cpu_data().vcpu;
    if is_hardware {
        vcpu.arch.hw_pending.set(irq_id);
    }
    vcpu.irq.set(irq_id);
    change_underflow_maintenance(true);
    false
}

/// Clear this pCPU's List registers and `hw_pending`, deactivating their
/// physical interrupts.
pub fn discard_local_guest_irqs() {
    let gich = GICH.get().unwrap();
    let empty_lrs = empty_lr_mask(gich);
    for index in 0..=gich.get_lr_num() as usize {
        let lr = GichLr::read(index);
        if !empty_lrs.get_bit(index) && lr.is_hw() {
            deactivate_physical_irq(lr.pintid());
        }
    }
    gich.clear_all_lr();
    change_underflow_maintenance(false);
    let vcpu = &this_cpu_data().vcpu;
    vcpu.arch.hw_pending.take_each(|irq_id| {
        vcpu.irq.clear(irq_id);
        deactivate_physical_irq(irq_id);
    });
}

// Clear the active state through the distributor.
fn deactivate_physical_irq(irq_id: usize) {
    if is_ppi(irq_id) || is_spi(irq_id) {
        GICD.get()
            .unwrap()
            .set_icactiver(irq_id / 32, 1 << (irq_id % 32));
    }
}

pub fn clear_guest_sgi_pending(target_cpu: usize, irq_id: usize) -> bool {
    clear_guest_sgi_pending_sources(target_cpu, irq_id, u8::MAX)
}

pub fn clear_guest_sgi_pending_sources(target_cpu: usize, irq_id: usize, source_mask: u8) -> bool {
    if !is_sgi(irq_id) {
        return false;
    }
    let target = crate::cpu_data::get_cpu_data(target_cpu);
    let control = target.ctrl_lock.lock();
    target.vcpu.arch.sgi_source[irq_id].fetch_and(!source_mask, Ordering::AcqRel);
    let pending_cleared = target.vcpu.arch.sgi_source[irq_id].load(Ordering::Acquire) == 0
        && target.vcpu.irq.clear(irq_id);
    drop(control);
    if target_cpu == this_cpu_id() {
        clear_lr_pending_sgi(irq_id, source_mask);
    }
    pending_cleared
}

fn clear_lr_pending_sgi(irq_id: usize, source_mask: u8) {
    let gich = GICH.get().unwrap();
    let empty_lrs = empty_lr_mask(gich);
    for index in 0..=gich.get_lr_num() as usize {
        if empty_lrs.get_bit(index) {
            continue;
        }
        let mut lr = GichLr::read(index);
        if lr.vintid() != irq_id || !lr.is_pending() || !source_mask.get_bit(lr.source_cpu()) {
            continue;
        }
        if lr.is_active() {
            lr.set_pending(false);
            lr.write(index);
        } else {
            gich.set_lr(index, 0);
            // The freed LR may have carried the EOI request of a deferred
            // source, so hand that source back to the pending bitmap.
            let cpu = this_cpu_data();
            if cpu.vcpu.arch.sgi_source[irq_id].load(Ordering::Acquire) != 0 {
                cpu.vcpu.irq.set(irq_id);
            }
        }
    }
}

pub(crate) struct PendingSgiLrSummary {
    pub pending_mask: u32,
    pub source_masks: [u8; SGIS_NUM],
}

pub(crate) fn read_pending_sgi_lr_summary() -> PendingSgiLrSummary {
    let gich = GICH.get().unwrap();
    let empty_lrs = empty_lr_mask(gich);
    let mut summary = PendingSgiLrSummary {
        pending_mask: 0,
        source_masks: [0; SGIS_NUM],
    };
    for index in 0..=gich.get_lr_num() as usize {
        if empty_lrs.get_bit(index) {
            continue;
        }
        let lr = GichLr::read(index);
        let irq_id = lr.vintid();
        if is_sgi(irq_id) && lr.is_pending() {
            summary.pending_mask.set_bit(irq_id, true);
            summary.source_masks[irq_id].set_bit(lr.source_cpu(), true);
        }
    }
    summary
}

pub(super) fn handle_maintenance_interrupt() {
    trace!("handle_maintenance_interrupt");
    handle_sgi_eoi_maintenance();
    flush_current_guest_irqs();
    change_underflow_maintenance(has_pending_maintenance_work());
}

// Handle EOI maintenance for SGI LRs: free each deactivated SGI LR that
// requested it for a deferred source, and repost that SGI if any source is
// still pending.
fn handle_sgi_eoi_maintenance() {
    let cpu = this_cpu_data();
    let gich = GICH.get().unwrap();
    let eoi_lrs = (gich.get_eisr(1) as u64) << 32 | gich.get_eisr(0) as u64;
    for index in 0..=gich.get_lr_num() as usize {
        if !eoi_lrs.get_bit(index) {
            continue;
        }
        let irq_id = GichLr::read(index).vintid();
        if !is_sgi(irq_id) {
            continue;
        }
        gich.set_lr(index, 0);
        if cpu.vcpu.arch.sgi_source[irq_id].load(Ordering::Acquire) != 0 {
            cpu.vcpu.irq.set(irq_id);
        }
    }
}

fn has_pending_maintenance_work() -> bool {
    this_cpu_data().vcpu.irq.has_pending_edges()
}

// GICH_HCR.UIE fires while at most one LR is valid, so with a single LR it
// would fire continuously. That case is not handled.
pub fn change_underflow_maintenance(is_enable: bool) {
    trace!("enable_maintenance_interrupt, is_enable is {}", is_enable);
    let mut hcr = GICH.get().unwrap().get_hcr();
    trace!("hcr is {}", hcr);
    if is_enable {
        hcr |= GICV2_GICH_HCR_UIE;
    } else {
        hcr &= !GICV2_GICH_HCR_UIE;
    }
    GICH.get().unwrap().set_hcr(hcr);
}

fn empty_lr_mask(gich: &GicHypervisorInterface) -> u64 {
    (gich.get_elrsr(1) as u64) << 32 | gich.get_elrsr(0) as u64
}
