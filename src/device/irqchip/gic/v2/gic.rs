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
//      Hangqi Ren <2572131118@qq.com>
use crate::device::irqchip::gic::v2::gicc::GICC;
use crate::device::irqchip::gic::v2::lr::{handle_maintenance_interrupt, inject_irq};
use crate::device::irqchip::{Injection, IntId, PIntId, HOST_DOORBELL_SGI, MAINTENANCE_INTERRUPT};
use crate::event::{check_events, dispatch_host_events};

pub fn gicv2_handle_irq() {
    let id = match claim_irq() {
        None => return,
        Some(Ok(id)) => id,
        Some(Err(raw)) => {
            warn!("unexpected INTID {}", raw);
            GICC.get().unwrap().set_eoir(raw);
            return;
        }
    };
    match id.get() {
        IntId::Sgi(sgi) => {
            deactivate_irq(id);
            if sgi == HOST_DOORBELL_SGI {
                dispatch_host_events(|| while check_events() {});
            } else {
                warn!("unexpected physical SGI {}", sgi);
            }
        }
        IntId::Ppi(MAINTENANCE_INTERRUPT) => {
            handle_maintenance_interrupt();
            deactivate_irq(id);
        }
        IntId::Ppi(_) | IntId::Spi(_) | IntId::Lpi(_) => {
            deactivate_irq(id);
            match id.hw() {
                Some(pid) => {
                    inject_irq(Injection::hardware(pid));
                }
                // The GICv2 IAR cannot report an LPI.
                None => warn!("dropping unexpected physical IRQ {}", id),
            }
        }
    }
}

// `None` when nothing is pending (1023); `Err` for an INTID that names no
// interrupt (1020..1023).
pub fn claim_irq() -> Option<Result<PIntId, u32>> {
    let irq = GICC.get().unwrap().get_iar() & 0x3ff;
    if irq >= 1023 {
        return None;
    }
    Some(IntId::try_from(irq).map(PIntId::new))
}

// deactivate irq: GIC doesn't care CPU ID.
pub fn deactivate_irq(id: PIntId) {
    GICC.get().unwrap().set_eoir(id.raw());
    if matches!(id.get(), IntId::Sgi(_) | IntId::Ppi(MAINTENANCE_INTERRUPT)) {
        GICC.get().unwrap().set_dir(id.raw());
    }
}
