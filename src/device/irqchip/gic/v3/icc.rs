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
// GICv3 CPU interface (ICC_*_EL1) system-register access.
//
// These registers are per-CPU and accessed from EL2 on the current CPU. They
// do not need a global lock; callers must not migrate between CPUs while using
// the returned state.

use crate::arch::aarch64::sysreg::{read_sysreg, write_sysreg};
use crate::device::irqchip::{IntId, PIntId};

const ICC_CTLR_EOIMODE: u64 = 1 << 1;
const ICC_IGRPEN1_ENABLE: u64 = 1 << 0;

pub(crate) struct Icc;

impl Icc {
    /// Initial physical priority mask used by hvisor.
    pub(crate) const DEFAULT_PRIORITY_MASK: u64 = 0xf0;

    /// Read ICC_IAR1_EL1 and classify the returned INTID.
    ///
    /// `None` is the spurious interrupt 1023. `Some(Err(raw))` is an INTID that
    /// names no interrupt (1020..1022 on this interface).
    pub(crate) fn acknowledge() -> Option<Result<IntId, u32>> {
        let iar = read_sysreg!(icc_iar1_el1) as u32;
        if iar == 0x3ff {
            return None;
        }
        Some(IntId::try_from(iar))
    }

    /// End the interrupt at the CPU interface, without deactivating it.
    pub(crate) fn eoi(id: PIntId) {
        write_sysreg!(icc_eoir1_el1, id.raw() as u64);
    }

    /// End an invalid/spurious IAR value that has no typed `IntId`.
    pub(crate) fn eoi_raw(raw: u32) {
        write_sysreg!(icc_eoir1_el1, raw as u64);
    }

    /// Deactivate an interrupt at the distributor.
    pub(crate) fn dir(id: PIntId) {
        write_sysreg!(icc_dir_el1, id.raw() as u64);
    }

    pub(crate) fn priority_mask() -> u64 {
        read_sysreg!(icc_pmr_el1)
    }

    pub(crate) fn set_priority_mask(value: u64) {
        write_sysreg!(icc_pmr_el1, value);
    }

    /// Initialize ICC_CTLR_EL1 with EOImode=1: ICC_EOIR1_EL1 only drops
    /// priority and ICC_DIR_EL1 performs the actual deactivation.
    pub(crate) fn enable_eoi_split() {
        write_sysreg!(icc_ctlr_el1, ICC_CTLR_EOIMODE);
    }

    pub(crate) fn enable_group1() {
        write_sysreg!(icc_igrpen1_el1, ICC_IGRPEN1_ENABLE);
    }

    /// Write the already-encoded ICC_SGI1R_EL1 target/SGI value.
    pub(crate) fn write_sgi1r(value: u64) {
        write_sysreg!(icc_sgi1r_el1, value);
    }
}
