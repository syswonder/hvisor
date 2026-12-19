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
use crate::arch::ipi;
use crate::arch::zone::HvArchZoneConfig;
use crate::arch::{GuestEdge, GuestLine};
use crate::config::HvZoneConfig;
use crate::cpu_data::{get_cpu_data, this_cpu_data, Vcpu, VcpuState};
use crate::zone::Zone;
use core::sync::atomic::{fence, Ordering};

/// What a `post_guest_irq()` call does to the guest IRQ.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub enum GuestIrq {
    /// Latch one interrupt until the next flush claims it.
    Edge(GuestEdge),
    /// Drive the line to this value; the next flush syncs it to the guest.
    Line(GuestLine, bool),
}

/// Post a guest IRQ to the target vCPU and kick its pCPU.
pub fn post_guest_irq(target_cpu: usize, irq: GuestIrq) -> bool {
    let target = get_cpu_data(target_cpu);
    let control = target.ctrl_lock.lock();
    if target.zone.is_none() {
        return false;
    }
    match irq {
        GuestIrq::Line(line, level) => {
            let changed = target.vcpu.irq.set_level(line.index(), level);
            drop(control);
            if changed {
                kick_vcpu(&target.vcpu, target_cpu);
            }
            true
        }
        GuestIrq::Edge(edge) => {
            if target.vcpu.state.is_stopped() {
                return false;
            }
            let irq_id = edge.index();
            // Coalesced with a pending post.
            if !target.vcpu.arch.prepare_post(edge) {
                return true;
            }
            if !target.vcpu.irq.set(irq_id) {
                return false;
            }
            drop(control);
            kick_vcpu(&target.vcpu, target_cpu);
            true
        }
    }
}

/// Ring the doorbell if `vcpu` may be in the guest, reading only its atomic
/// state.
//
// The fence pairs with `Vcpu::set_running()`.
pub fn kick_vcpu(vcpu: &Vcpu, target_pcpu_id: usize) {
    if target_pcpu_id == this_cpu_data().id {
        return;
    }
    fence(Ordering::SeqCst);
    match vcpu.state.load() {
        VcpuState::Running | VcpuState::Blocked => {
            ipi::arch_send_event(target_pcpu_id as u64, ipi::VCPU_KICK_DOORBELL);
        }
        VcpuState::Ready | VcpuState::Stopped => {}
    }
}

/// Install the current vCPU's posted guest IRQs (consumer side of
/// `post_guest_irq()`).
#[inline]
pub fn flush_current_guest_irqs() {
    crate::arch::vcpu::flush_guest_irqs();
}

#[cfg(all(irq_gicv2, target_arch = "aarch64"))]
pub mod gicv2;
#[cfg(all(irq_gicv2, target_arch = "aarch64"))]
pub use gicv2::{
    gicd::set_ispender,
    lr::{discard_local_guest_irqs, inject_irq},
    percpu_init, primary_init_early, primary_init_late,
    vgic::set_sgi_irq,
};

#[cfg(all(irq_gicv3, target_arch = "aarch64"))]
pub mod gicv3;
#[cfg(all(irq_gicv3, target_arch = "aarch64"))]
pub use gicv3::{
    gicd::set_ispender,
    lr::{discard_local_guest_irqs, inject_irq},
    percpu_init, primary_init_early, primary_init_late,
};

#[cfg(target_arch = "aarch64")]
pub mod gic;
#[cfg(target_arch = "aarch64")]
pub use gic::*;

impl Zone {
    pub fn virqc_init(&mut self, _config: &HvZoneConfig) {
        #[cfg(all(plic, target_arch = "riscv64"))]
        {
            self.vplic_init(_config);
        }
        #[cfg(all(aia, target_arch = "riscv64"))]
        {
            self.vaplic_init(_config);
            self.vimsic_init(_config);
        }
    }

    pub fn mmio_init(&mut self, hv_config: &HvArchZoneConfig) {
        #[cfg(all(irq_gicv2, target_arch = "aarch64"))]
        {
            self.vgicv2_mmio_init(hv_config);
            self.vgicv2_remap_init(hv_config);
        }
        #[cfg(all(irq_gicv3, target_arch = "aarch64"))]
        {
            self.vgicv3_mmio_init(hv_config);
        }
        #[cfg(all(plic, target_arch = "riscv64"))]
        {
            self.vplic_mmio_init(hv_config);
        }
        #[cfg(all(aia, target_arch = "riscv64"))]
        {
            self.vaplic_mmio_init(hv_config);
        }
        #[cfg(all(hypervisor_v0_6, target_arch = "riscv64"))]
        {
            #[cfg(sifive_ccache)]
            self.virtual_sifive_ccache_mmio_init();
            #[cfg(eic7700_sysreg)]
            self.virtual_syscon_mmio_init();
        }
        #[cfg(target_arch = "x86_64")]
        {
            self.ioapic_mmio_init(hv_config);
            // self.pci_config_space_mmio_init(hv_config);
        }
    }
}

#[cfg(all(aclint, target_arch = "riscv64"))]
pub mod aclint;

#[cfg(all(plic, target_arch = "riscv64"))]
pub mod plic;

#[cfg(all(plic, target_arch = "riscv64"))]
pub use plic::{inject_irq, percpu_init, primary_init_late};

#[cfg(all(aia, target_arch = "riscv64"))]
pub mod aia;

#[cfg(all(aia, target_arch = "riscv64"))]
pub use aia::{host_aplic, inject_irq, percpu_init, primary_init_late};

#[cfg(target_arch = "riscv64")]
pub fn primary_init_early() {
    // aclint is local interrupt controller
    // plic & aia is global interrupt controller
    #[cfg(plic)]
    plic::primary_init_early();
    #[cfg(aia)]
    aia::primary_init_early();
    #[cfg(aclint)]
    aclint::aclint_init(crate::platform::ACLINT_SSWI_BASE);
}

#[cfg(target_arch = "loongarch64")]
pub mod ls7a2000;

#[cfg(target_arch = "x86_64")]
pub mod pic;

#[cfg(target_arch = "loongarch64")]
pub use ls7a2000::{percpu_init, primary_init_early, primary_init_late};

#[cfg(target_arch = "x86_64")]
pub use pic::{inject_irq, percpu_init, post_guest_vector, primary_init_early, primary_init_late};
