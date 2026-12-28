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
use crate::atomic_bits::AtomicBits;
use crate::cpu_data::GUEST_IRQ_WORDS;
#[cfg(irq_gicv3)]
use crate::device::irqchip::gic::v3::lpi::PT_LPI_WORDS;
#[cfg(irq_gicv2)]
use crate::device::irqchip::{gic::v2::SgiSource, SGIS_NUM};
use crate::device::irqchip::{Phys, SgiId, SpiId, Virt};
#[cfg(irq_gicv2)]
use core::sync::atomic::{AtomicU8, Ordering};

/// Pending bitmap size; bits are GIC vINTIDs.
pub const GUEST_IRQ_NR: usize = crate::config::CONFIG_MAX_INTERRUPTS;

/// Level-triggered bitmap numbers; the rest are edges.
pub const GUEST_LINES: &[usize] = &[];

/// A guest edge IRQ, installed in a List register.
#[derive(Clone, Copy, Debug)]
pub enum GuestEdge {
    #[cfg(irq_gicv2)]
    Sgi(Virt<SgiId>, SgiSource),
    #[cfg(irq_gicv3)]
    Sgi(Virt<SgiId>),
    /// An SPI with no physical interrupt behind it (HW=0).
    SwSpi(Virt<SpiId>),
    /// A physical SPI that the guest deactivates (HW=1).
    #[allow(dead_code)]
    HwSpi { vid: Virt<SpiId>, pid: Phys<SpiId> },
}

impl GuestEdge {
    pub const fn index(self) -> usize {
        match self {
            #[cfg(irq_gicv2)]
            Self::Sgi(sgi, _) => sgi.index(),
            #[cfg(irq_gicv3)]
            Self::Sgi(sgi) => sgi.index(),
            Self::SwSpi(spi) => spi.index(),
            Self::HwSpi { vid, .. } => vid.index(),
        }
    }
}

/// No GIC interrupt is a level line in `Vcpu.irq`.
#[derive(Clone, Copy, Debug)]
pub enum GuestLine {}

impl GuestLine {
    pub const fn index(self) -> usize {
        match self {}
    }
}

/// Architecture-private vCPU state, separate from the host pCPU's `ArchCpu`.
pub struct ArchVcpu {
    #[cfg(irq_gicv2)]
    pub sgi_source: [AtomicU8; SGIS_NUM],
    /// Physical PPIs/SPIs among the `Vcpu.irq` bits; flush installs them as HW LRs.
    pub hw_pending: AtomicBits<GUEST_IRQ_WORDS>,
    /// Passthrough LPIs waiting for a List register; bit N is LPI table slot N.
    #[cfg(irq_gicv3)]
    pub pending_msi_pt: AtomicBits<PT_LPI_WORDS>,
}

impl ArchVcpu {
    pub const fn new() -> Self {
        Self {
            #[cfg(irq_gicv2)]
            sgi_source: [const { AtomicU8::new(0) }; SGIS_NUM],
            hw_pending: AtomicBits::new(),
            #[cfg(irq_gicv3)]
            pending_msi_pt: AtomicBits::new(),
        }
    }

    #[inline]
    pub fn prepare_post(&self, irq: GuestEdge) -> bool {
        #[cfg(irq_gicv2)]
        if let GuestEdge::Sgi(sgi, source) = irq {
            let previous_sources =
                self.sgi_source[sgi.index()].fetch_or(source.bit(), Ordering::AcqRel);
            return previous_sources & source.bit() == 0;
        }
        if let GuestEdge::HwSpi { vid, .. } = irq {
            self.hw_pending.set(vid.index());
        }
        true
    }

    // Not `hw_pending`: `discard_local_guest_irqs()` must deactivate its
    // physical IRQs on the vCPU's own pCPU.
    pub fn clear_irq_state(&self) {
        #[cfg(irq_gicv2)]
        for source in &self.sgi_source {
            source.store(0, Ordering::Release);
        }
        #[cfg(irq_gicv3)]
        self.pending_msi_pt.clear_all();
    }
}

/// Install the current vCPU's posted IRQs into the GIC list registers.
#[inline]
pub fn flush_guest_irqs() {
    #[cfg(irq_gicv2)]
    crate::device::irqchip::gic::v2::lr::flush_current_guest_irqs();
    #[cfg(irq_gicv3)]
    crate::device::irqchip::gic::v3::lr::flush_current_guest_irqs();
}
