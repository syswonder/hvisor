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
// GICv3 virtual CPU interface control (ICH_*_EL2) and List register values.
use crate::arch::aarch64::sysreg::{read_sysreg, write_sysreg};
use crate::device::irqchip::{HwIntId, Injection, IntId, Phys, VIntId};
use bit_field::BitField;

const ICH_HCR_EN: u64 = 1 << 0;
const ICH_HCR_UIE: u64 = 1 << 1;
const ICH_VMCR_VENG1: u64 = 1 << 1;

/// GICv3 hypervisor interface (ICH_*_EL2) system-register access.
///
/// These registers are per-CPU and accessed from EL2 on the current CPU. They
/// do not need a global lock, but callers must stay on the same CPU while
/// using the returned state.
pub(crate) struct Ich;

impl Ich {
    fn hcr() -> u64 {
        read_sysreg!(ich_hcr_el2)
    }

    fn set_hcr(value: u64) {
        write_sysreg!(ich_hcr_el2, value);
    }

    fn vtr() -> u64 {
        read_sysreg!(ich_vtr_el2)
    }

    fn set_vmcr(value: u64) {
        write_sysreg!(ich_vmcr_el2, value);
    }

    pub(crate) fn elrsr() -> u64 {
        read_sysreg!(ich_elrsr_el2)
    }

    pub(crate) fn num_priority_bits() -> usize {
        ((Self::vtr() >> 29) + 1) as usize
    }

    /// Initialize ICH_HCR_EL2 with En=1 and the other bits cleared.
    pub(crate) fn enable_virtual_cpu_interface() {
        Self::set_hcr(ICH_HCR_EN);
    }

    /// Enable/disable the underflow maintenance interrupt (ICH_HCR_EL2.UIE),
    /// preserving the other ICH_HCR_EL2 fields.
    pub(crate) fn set_underflow_interrupt(enabled: bool) {
        let mut hcr = Self::hcr();
        if enabled {
            hcr |= ICH_HCR_UIE;
        } else {
            hcr &= !ICH_HCR_UIE;
        }
        Self::set_hcr(hcr);
    }

    /// Program ICH_VMCR_EL2.VPMR from the physical PMR and enable virtual
    /// Group 1 interrupts.
    pub(crate) fn set_vmcr_from_priority_mask(priority_mask: u64) {
        let vmcr = ((priority_mask & 0xff) << 24) | ICH_VMCR_VENG1;
        Self::set_vmcr(vmcr);
    }

    /// Clear the implemented Group 1 active-priority registers.
    pub(crate) fn clear_active_priorities(num_priority_bits: usize) {
        if num_priority_bits >= 5 {
            Self::set_ap1r(0, 0);
        }
        if num_priority_bits >= 6 {
            Self::set_ap1r(1, 0);
        }
        if num_priority_bits > 6 {
            Self::set_ap1r(2, 0);
            Self::set_ap1r(3, 0);
        }
    }

    fn set_ap1r(index: usize, value: u64) {
        match index {
            0 => write_sysreg!(ICH_AP1R0_EL2, value),
            1 => write_sysreg!(ICH_AP1R1_EL2, value),
            2 => write_sysreg!(ICH_AP1R2_EL2, value),
            3 => write_sysreg!(ICH_AP1R3_EL2, value),
            _ => panic!("invalid ICH_AP1R index {}", index),
        }
    }
}

/// An ICH_LR<n>_EL2 value.
#[derive(Clone, Copy)]
pub struct IchLr(pub u64);

impl IchLr {
    pub fn new_pending(injection: Injection) -> Self {
        let mut lr = Self(0);
        lr.0.set_bits(0..32, injection.vid().raw() as u64);
        lr.0.set_bit(60, true);
        if let Some(pid) = injection.pid() {
            lr.0.set_bits(32..45, pid.raw() as u64); // pINTID
            lr.0.set_bit(61, true); // HW
        }
        lr.set_pending(true);
        lr
    }

    pub fn read(index: usize) -> Self {
        Self(read_lr(index))
    }

    pub fn write(self, index: usize) {
        write_lr(index, self.0);
    }

    pub fn vintid(self) -> Option<VIntId> {
        IntId::new(self.0.get_bits(0..32) as u32).map(VIntId::new)
    }

    pub fn is_hw(self) -> bool {
        self.0.get_bit(61)
    }

    pub fn pintid(self) -> Option<Phys<HwIntId>> {
        if !self.is_hw() {
            return None;
        }
        IntId::new(self.0.get_bits(32..45) as u32)
            .and_then(HwIntId::new)
            .map(Phys::new)
    }

    pub fn is_pending(self) -> bool {
        self.0.get_bit(62)
    }

    pub fn set_pending(&mut self, pending: bool) {
        self.0.set_bit(62, pending);
    }

    pub fn is_active(self) -> bool {
        self.0.get_bit(63)
    }
}

/// Number of implemented List registers.
//
// ICH_VTR_EL2.ListRegs[4:0] holds that number minus one. GICv3 defines at
// most 16 (`ICH_LR0..15_EL2`), which is also all `read_lr()`/`write_lr()` can
// reach.
pub fn list_regs_num() -> usize {
    (Ich::vtr().get_bits(0..5) as usize + 1).min(16)
}

pub fn read_lr(id: usize) -> u64 {
    let id = id as u64;
    match id {
        //TODO get lr size from gic reg
        0 => read_sysreg!(ich_lr0_el2),
        1 => read_sysreg!(ich_lr1_el2),
        2 => read_sysreg!(ich_lr2_el2),
        3 => read_sysreg!(ich_lr3_el2),
        4 => read_sysreg!(ich_lr4_el2),
        5 => read_sysreg!(ich_lr5_el2),
        6 => read_sysreg!(ich_lr6_el2),
        7 => read_sysreg!(ich_lr7_el2),
        8 => read_sysreg!(ich_lr8_el2),
        9 => read_sysreg!(ich_lr9_el2),
        10 => read_sysreg!(ich_lr10_el2),
        11 => read_sysreg!(ich_lr11_el2),
        12 => read_sysreg!(ich_lr12_el2),
        13 => read_sysreg!(ich_lr13_el2),
        14 => read_sysreg!(ich_lr14_el2),
        15 => read_sysreg!(ich_lr15_el2),
        _ => {
            error!("lr over");
            loop {}
        }
    }
}

pub fn write_lr(id: usize, val: u64) {
    let id = id as u64;
    match id {
        0 => write_sysreg!(ich_lr0_el2, val),
        1 => write_sysreg!(ich_lr1_el2, val),
        2 => write_sysreg!(ich_lr2_el2, val),
        3 => write_sysreg!(ich_lr3_el2, val),
        4 => write_sysreg!(ich_lr4_el2, val),
        5 => write_sysreg!(ich_lr5_el2, val),
        6 => write_sysreg!(ich_lr6_el2, val),
        7 => write_sysreg!(ich_lr7_el2, val),
        8 => write_sysreg!(ich_lr8_el2, val),
        9 => write_sysreg!(ich_lr9_el2, val),
        10 => write_sysreg!(ich_lr10_el2, val),
        11 => write_sysreg!(ich_lr11_el2, val),
        12 => write_sysreg!(ich_lr12_el2, val),
        13 => write_sysreg!(ich_lr13_el2, val),
        14 => write_sysreg!(ich_lr14_el2, val),
        15 => write_sysreg!(ich_lr15_el2, val),
        _ => {
            error!("lr over");
            loop {}
        }
    }
}
