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
use crate::{
    arch::{mm::new_s2_memory_set, sysreg::write_sysreg},
    consts::{MAX_CPU_NUM, PAGE_SIZE, PER_CPU_ARRAY_PTR, PER_CPU_SIZE},
    cpu_data::{this_cpu_data, VcpuState},
    device::irqchip::{discard_local_guest_irqs, flush_current_guest_irqs},
    memory::{
        addr::PHYS_VIRT_OFFSET, mm::PARKING_MEMORY_SET, GuestPhysAddr, HostPhysAddr, MemFlags,
        MemoryRegion, VirtAddr, PARKING_INST_PAGE,
    },
    platform::BOARD_MPIDR_MAPPINGS,
    zone::find_zone,
};
use aarch64_cpu::registers::{
    Readable, Writeable, ELR_EL2, HCR_EL2, MPIDR_EL1, SCTLR_EL1, SPSR_EL2, VTCR_EL2,
};
use core::ptr::addr_of;

use super::{
    mm::{get_parange, get_parange_bits, is_s2_pt_level3},
    trap::vmreturn,
};

pub const MPIDR_MASK: u64 = 0xff00ffffff;

pub fn cpu_start(cpuid: usize, start_addr: usize, opaque: usize) {
    let new_cpuid = {
        if cpuid >= MAX_CPU_NUM {
            panic!("Invalid cpuid: {}", cpuid);
        }
        BOARD_MPIDR_MAPPINGS[cpuid]
    };
    smccc::psci::cpu_on::<smccc::Smc>(new_cpuid, start_addr as _, opaque as _).unwrap_or_else(
        |err| {
            if let smccc::psci::error::Error::AlreadyOn = err {
            } else {
                panic!("can't wake up cpu {}", cpuid);
            }
        },
    );
}

#[repr(C)]
#[derive(Debug)]
pub struct GeneralRegisters {
    pub exit_reason: u64,
    pub usr: [u64; 31],
}

impl GeneralRegisters {
    pub fn clear(&mut self) {
        self.exit_reason = 0;
        self.usr.fill(0);
    }
}

#[repr(C)]
#[derive(Debug)]
pub struct ArchCpu {
    pub cpuid: usize,
    pub is_aarch32: bool,
}

impl ArchCpu {
    pub fn new(cpuid: usize) -> Self {
        Self {
            cpuid,
            is_aarch32: false,
        }
    }

    pub fn reset(&mut self, entry: usize, dtb: usize) {
        debug!(
            "cpu {} reset, entry: {:#x}, dtb: {:#x}",
            self.cpuid, entry, dtb
        );
        ELR_EL2.set(entry as _);
        SPSR_EL2.write(
            SPSR_EL2::D::SET
                + SPSR_EL2::A::SET
                + SPSR_EL2::I::SET
                + SPSR_EL2::F::SET
                + SPSR_EL2::M::EL1h,
        );

        let regs = self.guest_reg();
        regs.clear();
        regs.usr[0] = dtb as _; // dtb addr
        self.reset_vm_regs();
        self.activate_vmm();
    }

    fn activate_vmm(&self) {
        VTCR_EL2.write(
            VTCR_EL2::TG0::Granule4KB
                + VTCR_EL2::PS.val(get_parange() as _)
                + VTCR_EL2::SH0::Inner
                + VTCR_EL2::HA::Enabled
                + VTCR_EL2::SL0.val(if is_s2_pt_level3() { 1 } else { 2 })
                + VTCR_EL2::ORGN0::NormalWBRAWA
                + VTCR_EL2::IRGN0::NormalWBRAWA
                + VTCR_EL2::T0SZ.val(
                    64 - if is_s2_pt_level3() {
                        39
                    } else {
                        get_parange_bits() as _
                    },
                ),
        );
        HCR_EL2.write(
            HCR_EL2::RW::EL1IsAarch64
                + HCR_EL2::TSC::EnableTrapEl1SmcToEl2
                + HCR_EL2::VM::SET
                + HCR_EL2::IMO::SET
                + HCR_EL2::FMO::SET
                + HCR_EL2::API::SET
                + HCR_EL2::APK::SET,
        );
    }

    fn stack_top(&self) -> VirtAddr {
        PER_CPU_ARRAY_PTR as VirtAddr + (self.cpuid + 1) as usize * PER_CPU_SIZE
    }

    #[allow(clippy::mut_from_ref)]
    fn guest_reg(&self) -> &mut GeneralRegisters {
        unsafe { &mut *((self.stack_top() - 32 * 8) as *mut GeneralRegisters) }
    }

    fn reset_vm_regs(&self) {
        /* put the cpu in a reset state */
        /* AARCH64_TODO: handle big endian support */
        write_sysreg!(CNTKCTL_EL1, 0);
        write_sysreg!(PMCR_EL0, 0);

        // /* AARCH64_TODO: wipe floating point registers */
        // /* wipe special registers */
        write_sysreg!(SP_EL0, 0);
        write_sysreg!(SP_EL1, 0);
        write_sysreg!(SPSR_EL1, 0);

        // /* wipe the system registers */
        write_sysreg!(AFSR0_EL1, 0);
        write_sysreg!(AFSR1_EL1, 0);
        write_sysreg!(AMAIR_EL1, 0);
        write_sysreg!(CONTEXTIDR_EL1, 0);
        write_sysreg!(CPACR_EL1, 0);
        write_sysreg!(CSSELR_EL1, 0);
        write_sysreg!(ESR_EL1, 0);
        write_sysreg!(FAR_EL1, 0);
        write_sysreg!(MAIR_EL1, 0);
        write_sysreg!(PAR_EL1, 0);
        write_sysreg!(TCR_EL1, 0);
        write_sysreg!(TPIDRRO_EL0, 0);
        write_sysreg!(TPIDR_EL0, 0);
        write_sysreg!(TPIDR_EL1, 0);
        write_sysreg!(TTBR0_EL1, 0);
        write_sysreg!(TTBR1_EL1, 0);
        write_sysreg!(VBAR_EL1, 0);

        /* wipe timer registers */
        write_sysreg!(CNTVOFF_EL2, 0);
        write_sysreg!(CNTP_CTL_EL0, 0);
        write_sysreg!(CNTP_CVAL_EL0, 0);
        write_sysreg!(CNTP_TVAL_EL0, 0);
        write_sysreg!(CNTV_CTL_EL0, 0);
        write_sysreg!(CNTV_CVAL_EL0, 0);
        write_sysreg!(CNTV_TVAL_EL0, 0);

        // Disable EL1 MMU and all caches.
        SCTLR_EL1.set((1 << 11) | (1 << 20) | (3 << 22) | (3 << 28));
    }

    pub fn run(&mut self) -> ! {
        assert!(this_cpu_id() == self.cpuid);
        this_cpu_data().activate_gpm();
        self.reset(this_cpu_data().cpu_on_entry, this_cpu_data().dtb_ipa);
        if self.is_aarch32 {
            info!("cpu {} is aarch32", self.cpuid);
            // if guest runs at aarch32, set these registers to aarch32 mode
            HCR_EL2.write(
                HCR_EL2::RW::AllLowerELsAreAarch32
                    + HCR_EL2::TSC::EnableTrapEl1SmcToEl2
                    + HCR_EL2::VM::SET
                    + HCR_EL2::IMO::SET
                    + HCR_EL2::FMO::SET,
            );
            // Return to AArch32 Supervisor (SVC) mode, disable IRQ, FIQ, ABT
            SPSR_EL2.set(0x1D3);
        }
        // Clear List registers left by the previous guest.
        discard_local_guest_irqs();
        this_cpu_data().vcpu.set_running();
        info!(
            "cpu {} started at {:#x?}",
            self.cpuid,
            this_cpu_data().cpu_on_entry
        );
        flush_current_guest_irqs();
        unsafe {
            vmreturn(self.guest_reg() as *mut _ as usize);
        }
    }

    pub fn idle(&mut self) -> ! {
        self.idle_with(|| {})
    }

    pub fn idle_with(&mut self, on_stopped: impl FnOnce()) -> ! {
        debug!("cpu {} begin to be idle", self.cpuid);
        assert!(this_cpu_id() == self.cpuid);
        // Deactivate physical IRQs the guest still holds.
        discard_local_guest_irqs();

        // reset current cpu -> pc = 0x0 (wfi)
        PARKING_MEMORY_SET.call_once(|| {
            let parking_code: [u8; 8] = [0x7f, 0x20, 0x03, 0xd5, 0xff, 0xff, 0xff, 0x17]; // 1: wfi; b 1b
            unsafe {
                PARKING_INST_PAGE[..8].copy_from_slice(&parking_code);
            }

            let mut gpm = new_s2_memory_set();
            gpm.insert(MemoryRegion::new_with_offset_mapper(
                0 as GuestPhysAddr,
                unsafe {
                    addr_of!(PARKING_INST_PAGE) as *const _ as HostPhysAddr - PHYS_VIRT_OFFSET
                },
                PAGE_SIZE,
                MemFlags::READ | MemFlags::WRITE | MemFlags::IO,
            ))
            .unwrap();
            gpm
        });
        self.reset(0, this_cpu_data().dtb_ipa);
        unsafe { PARKING_MEMORY_SET.get().unwrap().activate() };

        let cpu_data = this_cpu_data();
        let lock = cpu_data.ctrl_lock.lock();
        cpu_data.vcpu.state.store(VcpuState::Stopped);
        drop(lock);
        on_stopped();

        info!("cpu {} start parking", self.cpuid);
        unsafe { vmreturn(self.guest_reg() as *mut _ as usize) }
    }
}

pub fn mpidr_to_cpuid(mpidr: u64) -> u64 {
    let mpidr = mpidr & MPIDR_MASK;
    (0..MAX_CPU_NUM)
        .find(|&i| BOARD_MPIDR_MAPPINGS[i] == mpidr)
        .unwrap() as u64
}

pub fn cpuid_to_mpidr_affinity(cpuid: u64) -> (u64, u64, u64, u64) {
    let mpidr = BOARD_MPIDR_MAPPINGS[cpuid as usize];
    let aff3 = (mpidr >> 32) & 0xff;
    let aff2 = (mpidr >> 16) & 0xff;
    let aff1 = (mpidr >> 8) & 0xff;
    let aff0 = mpidr & 0xff;
    (aff3, aff2, aff1, aff0)
}

pub fn this_cpu_id() -> usize {
    mpidr_to_cpuid(MPIDR_EL1.get()) as _
}

pub fn store_cpu_pointer_to_reg(_pointer: usize) {
    // println!("aarch64 doesn't support store cpu pointer to reg, pointer: {:#x}", pointer);
    return;
}

pub fn get_target_cpu(_irq: usize, zone_id: usize) -> usize {
    find_zone(zone_id)
        .unwrap()
        .read()
        .cpu_set()
        .first_cpu()
        .unwrap()
}
