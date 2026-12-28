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
#[cfg(irq_gicv2)]
use super::intid::SpiId;
use super::intid::{HwIntId, Phys, PpiId, SgiId, VIntId, Virt};
#[cfg(irq_gicv2)]
use super::v2::SgiSource;

/// How a virtual interrupt is installed in a List register.
#[derive(Clone, Copy, Debug)]
pub enum Injection {
    /// HW=1: deactivating `vid` in the guest also deactivates `pid`.
    Physical {
        vid: Virt<HwIntId>,
        pid: Phys<HwIntId>,
    },
    /// HW=0: no physical interrupt is tied to the LR. The source may still be
    /// hardware, e.g. a passthrough LPI, which has no active state.
    Software(SoftwareVid),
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

    pub fn software(vid: impl Into<SoftwareVid>) -> Self {
        Self::Software(vid.into())
    }

    pub fn vid(self) -> VIntId {
        match self {
            Self::Physical { vid, .. } => vid.into(),
            Self::Software(vid) => vid.into(),
        }
    }

    pub const fn pid(self) -> Option<Phys<HwIntId>> {
        match self {
            Self::Physical { pid, .. } => Some(pid),
            Self::Software(_) => None,
        }
    }
}

/// The vINTID of a software LR.
#[cfg(irq_gicv3)]
pub type SoftwareVid = VIntId;

/// The vINTID of a software LR. A GICv2 SGI LR also names its source CPU.
#[cfg(irq_gicv2)]
#[derive(Clone, Copy, Debug)]
pub enum SoftwareVid {
    Sgi { sgi: Virt<SgiId>, source: SgiSource },
    Ppi(Virt<PpiId>),
    Spi(Virt<SpiId>),
}

#[cfg(irq_gicv2)]
impl From<SoftwareVid> for VIntId {
    fn from(vid: SoftwareVid) -> Self {
        match vid {
            SoftwareVid::Sgi { sgi, .. } => sgi.into(),
            SoftwareVid::Ppi(ppi) => ppi.into(),
            SoftwareVid::Spi(spi) => spi.into(),
        }
    }
}

#[cfg(irq_gicv2)]
impl From<Virt<HwIntId>> for SoftwareVid {
    fn from(irq: Virt<HwIntId>) -> Self {
        match irq.get() {
            HwIntId::Ppi(ppi) => Self::Ppi(Virt::new(ppi)),
            HwIntId::Spi(spi) => Self::Spi(Virt::new(spi)),
        }
    }
}

#[cfg(irq_gicv2)]
impl From<Virt<SpiId>> for SoftwareVid {
    fn from(spi: Virt<SpiId>) -> Self {
        Self::Spi(spi)
    }
}

// Only PPIs and SPIs convert: an SGI needs a source CPU, which a `VIntId` lacks, and GICv2 has no LPIs.
#[cfg(irq_gicv2)]
impl TryFrom<VIntId> for SoftwareVid {
    type Error = VIntId;

    fn try_from(vid: VIntId) -> Result<Self, VIntId> {
        vid.hw().map(Self::from).ok_or(vid)
    }
}

/// The physical maintenance interrupt.
pub(crate) const MAINTENANCE_INTERRUPT: PpiId = PpiId::from_const(25);
/// The EL1 virtual timer.
#[cfg_attr(irq_gicv2, allow(dead_code))]
pub(crate) const VIRTUAL_TIMER: PpiId = PpiId::from_const(27);
/// The host doorbell.
pub(crate) const HOST_DOORBELL_SGI: SgiId = SgiId::from_const(crate::hypercall::SGI_IPI_ID as u32);
