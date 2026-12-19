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
use crate::device::irqchip::gic::v2::gicd::GICD;
use crate::device::irqchip::gic::v2::gich::{
    GicHypervisorInterface, GichLr, GICH, GICV2_GICH_HCR_UIE,
};
use crate::device::irqchip::gic::v2::SgiSource;
use crate::device::irqchip::{HwIntId, Injection, IntId, Phys, SgiId, VIntId, Virt, SGIS_NUM};
use bit_field::BitField;
use core::sync::atomic::Ordering;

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
    let hw = match IntId::try_from(irq_id) {
        Ok(IntId::Sgi(sgi)) => return install_sgi(cpu, Virt::new(sgi)),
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
    let hw_pending = &cpu.vcpu.arch.hw_pending;
    let is_hardware = hw_pending.test_and_clear(irq_id);
    let injection = if is_hardware {
        Injection::hardware(vid.identity())
    } else {
        Injection::software(vid.into())
    };
    if try_install_irq(injection) {
        return true;
    }
    if is_hardware {
        hw_pending.set(irq_id);
    }
    false
}

// Install one pending source of the SGI; the others stay in `sgi_source`.
fn install_sgi(cpu: &crate::cpu_data::PerCpu, sgi: Virt<SgiId>) -> bool {
    let sources = &cpu.vcpu.arch.sgi_source[sgi.index()];
    let Some(source_cpu) =
        SgiSource::new(sources.load(Ordering::Acquire).trailing_zeros() as usize)
    else {
        // Every source was cleared after the SGI was posted.
        return true;
    };
    let source_bit = source_cpu.bit();
    sources.fetch_and(!source_bit, Ordering::AcqRel);
    match try_install_software_sgi(sgi, source_cpu) {
        SgiInstall::Installed => {
            if sources.load(Ordering::Acquire) != 0 {
                cpu.vcpu.irq.set(sgi.index());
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
fn try_install_software_sgi(sgi: Virt<SgiId>, source_cpu: SgiSource) -> SgiInstall {
    let gich = GICH.get().unwrap();
    let empty_lrs = empty_lr_mask(gich);
    let mut free_lr = None;
    for index in 0..=gich.get_lr_num() as usize {
        if empty_lrs.get_bit(index) {
            free_lr.get_or_insert(index);
            continue;
        }
        let mut lr = GichLr::read(index);
        if lr.vintid() != Some(sgi.into()) {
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
    GichLr::new_pending_sgi(sgi, source_cpu).write(index);
    SgiInstall::Installed
}

// Install a PPI or SPI; LRs of the same VirtualID coalesce as for SGIs.
fn try_install_irq(injection: Injection) -> bool {
    let vid = injection.vid();
    let is_hardware = injection.pid().is_some();
    let gich = GICH.get().unwrap();
    let empty_lrs = empty_lr_mask(gich);
    let mut free_lr = None;
    for index in 0..=gich.get_lr_num() as usize {
        if empty_lrs.get_bit(index) {
            free_lr.get_or_insert(index);
            continue;
        }
        let mut lr = GichLr::read(index);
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
    GichLr::new_pending(injection).write(index);
    true
}

/// Inject an IRQ into this pCPU's List registers; when they are full, latch it
/// on the vCPU and return `false`.
pub fn inject_irq(injection: Injection) -> bool {
    if try_install_irq(injection) {
        return true;
    }
    let vcpu = &this_cpu_data().vcpu;
    match injection {
        Injection::Software { vid } => {
            vcpu.irq.set(vid.index());
        }
        Injection::Physical { vid, .. } => {
            vcpu.arch.hw_pending.set(vid.index());
            vcpu.irq.set(vid.index());
        }
    }
    change_underflow_maintenance(true);
    false
}

/// Clear this pCPU's List registers and `hw_pending`, deactivating their
/// physical interrupts.
pub fn discard_local_guest_irqs() {
    let gich = GICH.get().unwrap();
    let empty_lrs = empty_lr_mask(gich);
    for index in 0..=gich.get_lr_num() as usize {
        if empty_lrs.get_bit(index) {
            continue;
        }
        if let Some(pid) = GichLr::read(index).pintid() {
            deactivate_physical_irq(pid);
        }
    }
    gich.clear_all_lr();
    change_underflow_maintenance(false);
    let vcpu = &this_cpu_data().vcpu;
    vcpu.arch.hw_pending.take_each(|irq_id| {
        vcpu.irq.clear(irq_id);
        if let Ok(vid) = Virt::<HwIntId>::try_from(irq_id) {
            deactivate_physical_irq(vid.identity());
        }
    });
}

// Clear the active state through the distributor.
fn deactivate_physical_irq(pid: Phys<HwIntId>) {
    let irq_id = pid.raw() as usize;
    GICD.get()
        .unwrap()
        .set_icactiver(irq_id / 32, 1 << (irq_id % 32));
}

pub fn clear_guest_sgi_pending(target_cpu: usize, sgi: Virt<SgiId>) -> bool {
    clear_guest_sgi_pending_sources(target_cpu, sgi, u8::MAX)
}

pub fn clear_guest_sgi_pending_sources(
    target_cpu: usize,
    sgi: Virt<SgiId>,
    source_mask: u8,
) -> bool {
    let target = crate::cpu_data::get_cpu_data(target_cpu);
    let control = target.ctrl_lock.lock();
    let sources = &target.vcpu.arch.sgi_source[sgi.index()];
    sources.fetch_and(!source_mask, Ordering::AcqRel);
    let pending_cleared =
        sources.load(Ordering::Acquire) == 0 && target.vcpu.irq.clear(sgi.index());
    drop(control);
    if target_cpu == this_cpu_id() {
        clear_lr_pending_sgi(sgi, source_mask);
    }
    pending_cleared
}

fn clear_lr_pending_sgi(sgi: Virt<SgiId>, source_mask: u8) {
    let gich = GICH.get().unwrap();
    let empty_lrs = empty_lr_mask(gich);
    for index in 0..=gich.get_lr_num() as usize {
        if empty_lrs.get_bit(index) {
            continue;
        }
        let mut lr = GichLr::read(index);
        if lr.vintid() != Some(sgi.into())
            || !lr.is_pending()
            || source_mask & lr.source_cpu().bit() == 0
        {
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
            if cpu.vcpu.arch.sgi_source[sgi.index()].load(Ordering::Acquire) != 0 {
                cpu.vcpu.irq.set(sgi.index());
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
        if let Some(sgi) = lr.vintid().and_then(VIntId::sgi) {
            if lr.is_pending() {
                summary.pending_mask.set_bit(sgi.index(), true);
                summary.source_masks[sgi.index()] |= lr.source_cpu().bit();
            }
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
        let Some(sgi) = GichLr::read(index).vintid().and_then(VIntId::sgi) else {
            continue;
        };
        gich.set_lr(index, 0);
        if cpu.vcpu.arch.sgi_source[sgi.index()].load(Ordering::Acquire) != 0 {
            cpu.vcpu.irq.set(sgi.index());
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
