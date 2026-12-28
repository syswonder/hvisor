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
/// Pending bitmap size; bits are local APIC vectors.
pub const GUEST_IRQ_NR: usize = 256;

/// Level-triggered bitmap numbers; the rest are edges.
pub const GUEST_LINES: &[usize] = &[];

/// No guest edge IRQ is posted through `Vcpu.irq` yet.
#[derive(Clone, Copy, Debug)]
pub enum GuestEdge {}

impl GuestEdge {
    pub const fn index(self) -> usize {
        match self {}
    }
}

/// No guest level line exists.
#[derive(Clone, Copy, Debug)]
pub enum GuestLine {}

impl GuestLine {
    pub const fn index(self) -> usize {
        match self {}
    }
}

// Architecture-private vCPU state placeholder.
// Guest interrupts still go through `PENDING_VECTORS` via `post_guest_vector()`.
pub struct ArchVcpu;

impl ArchVcpu {
    pub const fn new() -> Self {
        Self
    }

    #[inline]
    pub fn prepare_post(&self, irq: GuestEdge) -> bool {
        match irq {}
    }

    pub fn clear_irq_state(&self) {}
}

pub fn flush_guest_irqs() {}
