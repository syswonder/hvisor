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
//! The GIC: `v2` and `v3`, and the code they share.
mod intid;
mod irq;
pub(crate) use intid::*;
pub(crate) use irq::*;

#[cfg(irq_gicv2)]
pub mod v2;
#[cfg(irq_gicv2)]
pub use v2::{
    gicd::set_ispender,
    lr::{discard_local_guest_irqs, inject_irq},
    percpu_init, primary_init_early, primary_init_late,
    vgic::set_sgi_irq,
};

#[cfg(irq_gicv3)]
pub mod v3;
#[cfg(irq_gicv3)]
pub use v3::{
    gicd::set_ispender,
    lr::{discard_local_guest_irqs, inject_irq},
    percpu_init, primary_init_early, primary_init_late,
};

/// ISPENDR0/ICPENDR0 value: SGIs in bits [15:0], PPIs in bits [31:16].
#[derive(Clone, Copy)]
pub(crate) struct PendingR0(u32);

impl PendingR0 {
    pub fn from_raw(raw: u32) -> Self {
        Self(raw)
    }

    pub fn raw(self) -> u32 {
        self.0
    }

    pub fn sgis(self) -> u16 {
        bit_field::BitField::get_bits(&self.0, 0..16) as u16
    }

    pub fn set_sgis(&mut self, sgis: u16) {
        bit_field::BitField::set_bits(&mut self.0, 0..16, sgis as u32);
    }
}

pub fn gic_handle_irq() {
    #[cfg(irq_gicv2)]
    v2::gic::gicv2_handle_irq();
    #[cfg(irq_gicv3)]
    v3::gic::gicv3_handle_irq_el1();
}

pub fn gic_send_event(cpu_id: u64, sgi: Phys<SgiId>) {
    #[cfg(irq_gicv3)]
    {
        /*Actually, the value passed to ICC_SGI1R_EL1 should be derived from
        the MPIDR of the target CPU. However, since we cannot access this
        register on the sender side, we have reverse-engineered a value
        here using the cpu_id.
        Due to differences in how some CPU implementations (e.g., RK3568 and RK3588)
        encode affinity values in MPIDR, we use conditional compilation to handle
        platform-specific mappings between cpu_id and interrupt target affinity.
        */

        use crate::arch::cpu::cpuid_to_mpidr_affinity;
        use crate::arch::sysreg::write_sysreg;
        let (aff3, aff2, aff1, aff0) = cpuid_to_mpidr_affinity(cpu_id);
        let target_list = 1 << aff0;
        let irm: u64 = 0 << 40;
        let sgi_id: u64 = (sgi.raw() as u64) << 24;
        let val: u64 = (aff1 << 16) | (aff2 << 32) | (aff3 << 48) | irm | sgi_id | target_list;
        write_sysreg!(icc_sgi1r_el1, val);
        debug!("write sgi sys value = {:#x}", val);
    }
    #[cfg(irq_gicv2)]
    {
        let target_list: u64 = 1 << cpu_id;
        set_sgi_irq(sgi, target_list as usize, 0);
    }
}

pub fn reg_range(base: usize, n: usize, size: usize) -> core::ops::Range<usize> {
    base..(base + n * size)
}
