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
use crate::arch::GUEST_IRQ_NR;
use crate::config::HvZoneConfig;
use crate::cpu_data::{get_cpu_data, this_cpu_data, GuestCpuIrqState, Vcpu, VcpuState};
use crate::zone::Zone;
use core::sync::atomic::{fence, Ordering};

#[cfg(target_arch = "aarch64")]
pub(crate) const SGIS_NUM: usize = SGI_RANGE.end;

/// What a `post_guest_irq()` call does to the guest IRQ.
//
// Each IRQ number has a fixed trigger type: numbers in `GUEST_LINES` are
// level-triggered and take `Level`; all others are edge-triggered and take
// `Edge`. `post_guest_irq()` returns `false` on a mismatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestIrqSignal {
    /// Latch one interrupt until the next flush claims it.
    Edge,
    /// Drive the line to this value; the next flush syncs it to the guest.
    Level(bool),
}

/// Post a guest IRQ to the target vCPU and kick its pCPU. `source_cpu` is used
/// only by GICv2.
pub fn post_guest_irq(
    target_cpu: usize,
    irq_id: usize,
    source_cpu: Option<usize>,
    signal: GuestIrqSignal,
) -> bool {
    if irq_id >= GUEST_IRQ_NR {
        return false;
    }
    // Only SGIs and SPIs can be posted so far; the LR flush has no PPI path
    // yet. PPIs (e.g. a vCPU virtual timer) and LPIs (virtio-pci or
    // passthrough MSI) still go through `inject_irq()`. Posting LPIs (>= 8192)
    // will also need storage beyond `GUEST_IRQ_NR`.
    #[cfg(target_arch = "aarch64")]
    if !is_sgi(irq_id) && !is_spi(irq_id) {
        return false;
    }
    let target = get_cpu_data(target_cpu);
    let control = target.ctrl_lock.lock();
    if target.zone.is_none() {
        return false;
    }
    if GuestCpuIrqState::is_line(irq_id) {
        let GuestIrqSignal::Level(level) = signal else {
            return false;
        };
        let changed = target.vcpu.irq.set_level(irq_id, level);
        drop(control);
        if changed {
            kick_vcpu(&target.vcpu, target_cpu);
        }
        return true;
    }
    if signal != GuestIrqSignal::Edge || target.vcpu.state.is_stopped() {
        return false;
    }
    // Coalesced with a pending post.
    if !target.vcpu.arch.prepare_post(irq_id, source_cpu) {
        return true;
    }
    if !target.vcpu.irq.set(irq_id) {
        return false;
    }
    drop(control);
    kick_vcpu(&target.vcpu, target_cpu);
    true
}

/// Post a software SPI, one with no physical interrupt behind it. Returns
/// `false` for an INTID that is not an SPI.
#[cfg(target_arch = "aarch64")]
pub fn post_guest_spi(target_cpu: usize, irq_id: usize) -> bool {
    if !is_spi(irq_id) {
        error!("invalid guest SPI {} for CPU{}", irq_id, target_cpu);
        return false;
    }
    // A CPU leaving its zone may reject the post; that is not an argument
    // error.
    post_guest_irq(target_cpu, irq_id, None, GuestIrqSignal::Edge);
    true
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

/// Run the controller-independent pending claim/retry flow.
#[cfg(not(irq_gicv3))]
pub fn flush_guest_irq_state(
    state: &GuestCpuIrqState,
    install: impl FnMut(usize) -> bool,
    rearm_maintenance: impl FnOnce(),
) {
    if state.flush_pending_with(install) {
        rearm_maintenance();
    }
}

#[cfg(all(irq_gicv2, target_arch = "aarch64"))]
pub mod gicv2;
#[cfg(all(irq_gicv2, target_arch = "aarch64"))]
pub use gicv2::{
    gicd::set_ispender, lr::inject_irq, percpu_init, primary_init_early, primary_init_late,
    vgic::set_sgi_irq,
};

#[cfg(all(irq_gicv3, target_arch = "aarch64"))]
pub mod gicv3;
#[cfg(all(irq_gicv3, target_arch = "aarch64"))]
pub use gicv3::{
    gicd::set_ispender, lr::inject_irq, percpu_init, primary_init_early, primary_init_late,
};

// GIC INTID ranges, shared by GICv2 and GICv3.
#[cfg(target_arch = "aarch64")]
pub(crate) const SGI_RANGE: core::ops::Range<usize> = 0..16;
// INTIDs 1020..1024 are special and never name an interrupt.
#[cfg(target_arch = "aarch64")]
pub(crate) const SPI_RANGE: core::ops::Range<usize> = 32..1020;

#[cfg(target_arch = "aarch64")]
pub(crate) fn is_sgi(intid: usize) -> bool {
    SGI_RANGE.contains(&intid)
}

#[cfg(all(target_arch = "aarch64", irq_gicv3))]
pub(crate) fn is_ppi(intid: usize) -> bool {
    (SGI_RANGE.end..SPI_RANGE.start).contains(&intid)
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn is_spi(intid: usize) -> bool {
    SPI_RANGE.contains(&intid)
}

// LPIs exist only on GICv3 (delivered through the ITS).
#[cfg(all(irq_gicv3, target_arch = "aarch64"))]
pub(crate) const LPI_START: usize = 8192;

#[cfg(all(irq_gicv3, target_arch = "aarch64"))]
pub(crate) fn is_lpi(intid: usize) -> bool {
    intid >= LPI_START
}

/// ISPENDR0/ICPENDR0 value: SGIs in bits [15:0], PPIs in bits [31:16].
#[cfg(target_arch = "aarch64")]
#[derive(Clone, Copy)]
pub(crate) struct PendingR0(u32);

#[cfg(target_arch = "aarch64")]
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

#[cfg(target_arch = "aarch64")]
pub fn gic_handle_irq() {
    #[cfg(irq_gicv2)]
    gicv2::gic::gicv2_handle_irq();
    #[cfg(irq_gicv3)]
    gicv3::gic::gicv3_handle_irq_el1();
}

#[cfg(target_arch = "aarch64")]
pub fn gic_send_event(cpu_id: u64, sgi_num: u64) {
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
        let sgi_id: u64 = sgi_num << 24;
        let val: u64 = (aff1 << 16) | (aff2 << 32) | (aff3 << 48) | irm | sgi_id | target_list;
        write_sysreg!(icc_sgi1r_el1, val);
        debug!("write sgi sys value = {:#x}", val);
    }
    #[cfg(irq_gicv2)]
    {
        let sgi_id: u64 = sgi_num;
        let target_list: u64 = 1 << cpu_id;
        set_sgi_irq(sgi_id as usize, target_list as usize, 0);
    }
}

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
