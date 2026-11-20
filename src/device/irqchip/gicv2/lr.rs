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
use crate::device::irqchip::gicv2::gich::{
    GicHypervisorInterface, GichLr, GICH, GICV2_GICH_HCR_UIE, GICV2_GICH_LR_HW,
    GICV2_GICH_LR_PENDING_STATE, GICV2_GICH_LR_PHYSID_SHIFT,
};
use crate::device::irqchip::gicv2::pending::PENDING_VIRQS;
use crate::device::irqchip::{is_sgi, is_spi, SGIS_NUM};
use bit_field::BitField;
use core::sync::atomic::Ordering;

pub const MAINTENANCE_INTERRUPT: u64 = 25;

pub fn flush_current_guest_irqs() {
    let cpu = this_cpu_data();
    if cpu.zone.is_none() || cpu.vcpu.state.is_stopped() {
        return;
    }
    let state = &cpu.vcpu.irq;
    crate::device::irqchip::flush_guest_irq_state(
        state,
        |irq_id| install_pending_guest_irq(cpu, irq_id),
        || change_underflow_maintenance(true),
    );
}

fn install_pending_guest_irq(cpu: &crate::cpu_data::PerCpu, irq_id: usize) -> bool {
    if is_spi(irq_id) {
        return try_install_software_spi(irq_id);
    }
    if !is_sgi(irq_id) {
        // `post_guest_irq()` only accepts SGIs and SPIs for now, so nothing else
        // should get here. Returning `false` would mean "LR full" and rearm
        // maintenance forever, so drop it instead. Extend this together with
        // `post_guest_irq()` when PPIs or LPIs start being posted.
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

// Install a software SPI; LRs of the same VirtualID coalesce as for SGIs.
fn try_install_software_spi(irq_id: usize) -> bool {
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
        // Active-only LRs become pending; pending ones coalesce.
        if !lr.is_pending() {
            lr.set_pending(true);
            lr.write(index);
        }
        return true;
    }
    let Some(index) = free_lr else {
        return false;
    };
    GichLr::new_pending_spi(irq_id).write(index);
    true
}

pub fn inject_irq(irq_id: usize, is_sgi: bool) -> bool {
    let elrsr: u64 =
        (GICH.get().unwrap().get_elrsr(1) as u64) << 32 | GICH.get().unwrap().get_elrsr(0) as u64;
    let lr_num: isize = GICH.get().unwrap().get_lr_num() as isize;
    let lr_pint_mask: usize = 0x3ff << 10;
    let mut free_lr: isize = -1;
    for i in 0..=lr_num {
        if (1 << i) & elrsr > 0 {
            free_lr = i;
            continue;
        }
        let lr = GICH.get().unwrap().get_lr(i as usize) as usize;
        let pint = (lr & lr_pint_mask) >> 10;
        if pint == irq_id {
            trace!("virtual irq {} enables again", irq_id);
            return true;
        }
    }
    if free_lr == -1 {
        warn!("no free lr");
        for i in 0..=lr_num {
            let lr = GICH.get().unwrap().get_lr(i as usize) as usize;
            warn!("lr[{}]: {:#x}", i, lr);
        }
        PENDING_VIRQS
            .get()
            .unwrap()
            .add_irq(irq_id, is_sgi)
            .unwrap();
        change_underflow_maintenance(true);
        false
    } else {
        /* inject group 0 irq */
        // config vint bit 0-9
        let mut val = irq_id;
        // config pending state bit 28
        val = val | GICV2_GICH_LR_PENDING_STATE;
        if !is_sgi {
            // config pint bit 10-19
            val = val | (irq_id << GICV2_GICH_LR_PHYSID_SHIFT);
            // config hw bit 31
            val = val | GICV2_GICH_LR_HW;
        }
        GICH.get().unwrap().set_lr(free_lr as usize, val as u32);
        true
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
    while let Some((irq_id, is_sgi)) = PENDING_VIRQS.get().unwrap().fetch_irq() {
        let is_injected: bool = inject_irq(irq_id, is_sgi);
        if is_injected {
            trace!("inject pending irq {:#x} in maintenance interrupt", irq_id);
        }
        if !is_injected {
            PENDING_VIRQS.get().unwrap().add_irq(irq_id, is_sgi);
            change_underflow_maintenance(true);
            return;
        }
    }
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
    this_cpu_data().vcpu.irq.has_pending_edges() || PENDING_VIRQS.get().unwrap().has_pending()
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
