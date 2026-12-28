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
// Physical GICv3 interrupt entry: acknowledge, dispatch and deactivate.
use super::lr::{handle_maintenance_interrupt, handle_passthrough_lpi, inject_irq};
use crate::arch::aarch64::sysreg::{read_sysreg, write_sysreg};
use crate::device::irqchip::{
    HwIntId, Injection, IntId, PIntId, Phys, HOST_DOORBELL_SGI, MAINTENANCE_INTERRUPT,
    VIRTUAL_TIMER,
};
use crate::event::{check_events, dispatch_host_events};
#[cfg(all(dwc_pcie, dwc_msi))]
use crate::pci::dwc_msi::{dwc_msi_transfer_and_inject, get_domain_id_by_irq};
use core::sync::atomic::AtomicU64;

static TIMER_INTERRUPT_COUNTER: AtomicU64 = AtomicU64::new(0);
// how often to print timer interrupt counter
const TIMER_INTERRUPT_PRINT_INTERVAL: u64 = 50;

pub fn gicv3_handle_irq_el1() {
    while let Some(claimed) = claim_irq() {
        let id = match claimed {
            Ok(id) => id,
            Err(raw) => {
                warn!("unexpected INTID {}", raw);
                write_sysreg!(icc_eoir1_el1, raw as u64);
                continue;
            }
        };
        let pid = match id.get() {
            IntId::Sgi(sgi) => {
                deactivate_irq(id);
                if sgi == HOST_DOORBELL_SGI {
                    dispatch_host_events(|| while check_events() {});
                } else {
                    warn!("unexpected physical SGI {}", sgi);
                }
                continue;
            }
            IntId::Ppi(MAINTENANCE_INTERRUPT) => {
                handle_maintenance_interrupt();
                deactivate_irq(id);
                continue;
            }
            IntId::Ppi(VIRTUAL_TIMER) => {
                TIMER_INTERRUPT_COUNTER.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
                if TIMER_INTERRUPT_COUNTER.load(core::sync::atomic::Ordering::SeqCst)
                    % TIMER_INTERRUPT_PRINT_INTERVAL
                    == 0
                {
                    trace!(
                        "Virtual timer interrupt, counter = {}",
                        TIMER_INTERRUPT_COUNTER.load(core::sync::atomic::Ordering::SeqCst)
                    );
                }
                HwIntId::Ppi(VIRTUAL_TIMER)
            }
            IntId::Ppi(ppi) => {
                warn!("not know irq id = {}", ppi);
                HwIntId::Ppi(ppi)
            }
            IntId::Spi(spi) => {
                trace!("*** get spi irq id = {}", spi);

                #[cfg(all(dwc_pcie, dwc_msi))]
                if let Some(domain_id) = get_domain_id_by_irq(Phys::new(spi)) {
                    deactivate_irq(id);
                    if !dwc_msi_transfer_and_inject(domain_id, Phys::new(spi)) {
                        write_sysreg!(icc_dir_el1, id.raw() as u64);
                    }
                    continue;
                }
                HwIntId::Spi(spi)
            }
            IntId::Lpi(lpi) => {
                trace!("*** get lpi irq id = {}", lpi);
                handle_passthrough_lpi(Phys::new(lpi));
                deactivate_irq(id);
                continue;
            }
        };
        inject_irq(Injection::hardware(Phys::new(pid)));
        deactivate_irq(id);
    }
    trace!("handle done")
}

// `None` when nothing is pending (1023); `Err` for an INTID that names no
// interrupt, such as 1020..1023.
fn claim_irq() -> Option<Result<PIntId, u32>> {
    let iar = read_sysreg!(icc_iar1_el1) as u32;
    if iar == 0x3ff {
        return None;
    }
    Some(IntId::try_from(iar).map(PIntId::new))
}

fn deactivate_irq(id: PIntId) {
    write_sysreg!(icc_eoir1_el1, id.raw() as u64);
    if matches!(id.get(), IntId::Sgi(_) | IntId::Ppi(MAINTENANCE_INTERRUPT)) {
        write_sysreg!(icc_dir_el1, id.raw() as u64);
    }
}
