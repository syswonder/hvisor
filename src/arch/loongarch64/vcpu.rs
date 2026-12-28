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
use crate::cpu_data::this_cpu_data;
use crate::device::irqchip::ls7a2000::sync_guest_line;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

/// Pending bitmap size; bits are guest ESTAT.IS lines (0..=12).
pub const GUEST_IRQ_NR: usize = 13;

/// Guest ESTAT line of the IPI interrupt.
pub const INT_IPI: usize = 12;

/// Level-triggered bitmap numbers; the rest are edges.
//
// HWI0..=HWI7 are ESTAT.IS bits 2..=9.
pub const GUEST_LINES: &[usize] = &[2, 3, 4, 5, 6, 7, 8, 9, INT_IPI];

/// No guest IRQ is edge-triggered.
#[derive(Clone, Copy, Debug)]
pub enum GuestEdge {}

impl GuestEdge {
    pub const fn index(self) -> usize {
        match self {}
    }
}

/// A guest level line: HWI0..=HWI7 or the IPI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestLine(u8);

impl GuestLine {
    pub const IPI: Self = Self(INT_IPI as u8);

    /// The HWI line at ESTAT bit `irq` (2..=9).
    pub const fn hwi(irq: usize) -> Option<Self> {
        if irq >= 2 && irq <= 9 {
            Some(Self(irq as u8))
        } else {
            None
        }
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

const IPI_ENABLE_RESET: u32 = 0xffff_ffff;

pub struct ArchVcpu {
    pub ipi: VirtIpiRegs,
}

impl ArchVcpu {
    pub const fn new() -> Self {
        Self {
            ipi: VirtIpiRegs::new(),
        }
    }

    #[inline]
    pub fn prepare_post(&self, irq: GuestEdge) -> bool {
        match irq {}
    }

    pub fn clear_irq_state(&self) {
        self.ipi.status.store(0, Ordering::Release);
    }
}

/// Guest-visible IPI registers of one vCPU.
pub struct VirtIpiRegs {
    pub status: AtomicU32,
    pub status_lock: Mutex<()>,
    pub enable: AtomicU32,
    pub mailbox: [AtomicU64; 4],
}

impl VirtIpiRegs {
    pub const fn new() -> Self {
        Self {
            status: AtomicU32::new(0),
            status_lock: Mutex::new(()),
            enable: AtomicU32::new(IPI_ENABLE_RESET),
            mailbox: [const { AtomicU64::new(0) }; 4],
        }
    }

    pub fn reset(&self) {
        self.status.store(0, Ordering::Release);
        self.enable.store(IPI_ENABLE_RESET, Ordering::Release);
        for mailbox in &self.mailbox {
            mailbox.store(0, Ordering::Release);
        }
    }
}

/// Sync dirty guest lines to GINTC.VIP and GCSR ESTAT.
pub fn flush_guest_irqs() {
    this_cpu_data().vcpu.irq.take_dirty_lines(sync_guest_line);
}
