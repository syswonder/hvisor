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
//! How hvisor uses GIC INTIDs: how a virtual interrupt goes into a List
//! register, and the INTIDs hvisor itself owns.
use super::intid::{HwIntId, Phys, PpiId, SgiId, VIntId, Virt};

/// How a virtual interrupt is installed in a List register.
#[derive(Clone, Copy, Debug)]
pub enum Injection {
    /// HW=1: deactivating `vid` in the guest also deactivates `pid`.
    Physical {
        vid: Virt<HwIntId>,
        pid: Phys<HwIntId>,
    },
    /// HW=0: no physical interrupt is tied to the LR. The source may still be
    /// hardware, e.g. a passthrough LPI, which has no active state. GICv2
    /// SGIs need a source CPU and use `GichLr::new_pending_sgi()` instead.
    Software { vid: VIntId },
}

impl Injection {
    /// A passthrough PPI or SPI in a hardware LR, with the same vINTID and
    /// pINTID. Passthrough LPIs are renumbered and use software LRs.
    pub fn hardware(pid: Phys<HwIntId>) -> Self {
        Self::Physical {
            vid: pid.identity(),
            pid,
        }
    }

    pub const fn software(vid: VIntId) -> Self {
        Self::Software { vid }
    }

    pub const fn vid(self) -> VIntId {
        match self {
            Self::Physical { vid, .. } => VIntId::new(vid.get().intid()),
            Self::Software { vid } => vid,
        }
    }

    pub const fn pid(self) -> Option<Phys<HwIntId>> {
        match self {
            Self::Physical { pid, .. } => Some(pid),
            Self::Software { .. } => None,
        }
    }
}

/// The physical maintenance interrupt.
pub(crate) const MAINTENANCE_INTERRUPT: PpiId = PpiId::from_const(25);
/// The EL1 virtual timer.
#[cfg_attr(irq_gicv2, allow(dead_code))]
pub(crate) const VIRTUAL_TIMER: PpiId = PpiId::from_const(27);
/// The host doorbell.
pub(crate) const HOST_DOORBELL_SGI: SgiId = SgiId::from_const(crate::hypercall::SGI_IPI_ID as u32);
