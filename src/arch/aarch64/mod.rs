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
mod cache;
pub mod consts;
pub mod cpu;
pub mod entry;
pub mod hypercall;
pub mod ipi;
pub mod ivc;
pub mod mm;
pub mod mmu;
pub mod paging;
pub mod s2pt;
pub mod sysreg;
pub mod time;
pub mod trap;
pub mod vcpu;
pub mod zone;
pub use s2pt::stage2_mode_detect;
pub use s2pt::Stage2PageTable;
pub use vcpu::{ArchVcpu, GuestEdge, GuestLine, GUEST_IRQ_NR, GUEST_LINES};
#[cfg(aarch64_uefi_support)]
pub mod uefi;

pub fn arch_config_by_args(_cpuid: usize, _host_dtb: usize) {
    #[cfg(aarch64_uefi_support)]
    uefi::memory_map_init(_host_dtb);
}
