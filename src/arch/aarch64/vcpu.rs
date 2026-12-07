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
use crate::device::irqchip::gicv3::lpi::PT_LPI_WORDS;
#[cfg(irq_gicv2)]
use crate::device::irqchip::{gicv2::MAX_CPU_NUM, is_sgi, SGIS_NUM};
#[cfg(irq_gicv2)]
use core::sync::atomic::{AtomicU8, Ordering};

/// Pending bitmap size; bits are GIC vINTIDs.
pub const GUEST_IRQ_NR: usize = crate::config::CONFIG_MAX_INTERRUPTS;

/// Level-triggered bitmap numbers; the rest are edges.
pub const GUEST_LINES: &[usize] = &[];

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
    pub fn prepare_post(&self, irq_id: usize, source_cpu: Option<usize>) -> bool {
        #[cfg(irq_gicv2)]
        if is_sgi(irq_id) {
            let source_cpu = source_cpu
                .filter(|source_cpu| *source_cpu < MAX_CPU_NUM)
                .expect("GICv2 SGI source must be validated by the caller");
            let source_bit = 1u8 << source_cpu;
            let previous_sources = self.sgi_source[irq_id].fetch_or(source_bit, Ordering::AcqRel);
            return previous_sources & source_bit == 0;
        }
        #[cfg(not(irq_gicv2))]
        let _ = (irq_id, source_cpu);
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
    crate::device::irqchip::gicv2::lr::flush_current_guest_irqs();
    #[cfg(irq_gicv3)]
    crate::device::irqchip::gicv3::lr::flush_current_guest_irqs();
}
