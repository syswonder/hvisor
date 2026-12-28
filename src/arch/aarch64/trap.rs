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
use aarch64_cpu::{asm::wfi, registers::*};
use bit_field::BitField;
use core::arch::global_asm;

use smccc::{
    arch,
    psci::{
        self, AffinityState, Error as PsciError, LowestAffinityLevel, MigrateType, Version,
        PSCI_AFFINITY_INFO_32, PSCI_AFFINITY_INFO_64, PSCI_CPU_OFF, PSCI_CPU_ON_32, PSCI_CPU_ON_64,
        PSCI_CPU_SUSPEND_32, PSCI_CPU_SUSPEND_64, PSCI_FEATURES, PSCI_MIGRATE_INFO_TYPE,
        PSCI_SYSTEM_OFF, PSCI_SYSTEM_RESET, PSCI_VERSION,
    },
};

use super::cpu::{mpidr_to_cpuid, try_mpidr_to_cpuid, GeneralRegisters, MPIDR_MASK};
use crate::arch::sysreg::smc_call;
use crate::zone::zone_error;
use crate::{
    arch::{ipi, sysreg::read_sysreg},
    cpu_data::{get_cpu_data, this_cpu_data, this_zone, VcpuState},
    device::irqchip::gic_handle_irq,
    event::{send_event, IPI_EVENT_SHUTDOWN, IPI_EVENT_WAKEUP},
    hypercall::{HyperCall, SGI_IPI_ID},
    memory::{mmio_handle_access, GuestPhysAddr, MMIOAccess},
    zone::{is_this_root_zone, remove_zone},
};

global_asm!(
    include_str!("./trap.S"),
    sym arch_handle_exit
);

#[allow(dead_code)]
#[allow(non_snake_case)]
#[allow(non_upper_case_globals)]
pub mod ExceptionType {
    pub const EXIT_REASON_EL2_ABORT: u64 = 0x0;
    pub const EXIT_REASON_EL2_IRQ: u64 = 0x1;
    pub const EXIT_REASON_EL1_ABORT: u64 = 0x2;
    pub const EXIT_REASON_EL1_IRQ: u64 = 0x3;
    pub const EXIT_REASON_EL1_AARCH32_ABORT: u64 = 0x4;
    pub const EXIT_REASON_EL1_AARCH32_IRQ: u64 = 0x5;
}
const SMC_TYPE_MASK: u64 = 0x3F000000;
#[allow(non_snake_case)]
pub mod SmcType {
    pub const ARCH_SC: u64 = 0x0;
    pub const SIP_SC: u64 = 0x02000000;
    pub const STANDARD_SC: u64 = 0x04000000;
    pub const TOS_SC_START: u64 = 0x32000000;
    pub const TOS_SC_END: u64 = 0x3F000000;
}

#[allow(unused)]
const ARM_SMCCC_NOT_SUPPORTED: i64 = -1;
const SMCCC_64_BIT: u32 = 1 << 30;

extern "C" {
    fn _hyp_trap_vector();
}

pub fn install_trap_vector() {
    // Set the trap vector.
    VBAR_EL2.set(_hyp_trap_vector as _);
}

// ----------------------------------------------

#[allow(unused)]
pub enum TrapReturn {
    TrapHandled = 1,
    TrapUnhandled = 0,
    TrapForbidden = -1,
}

/*From hyp_vec->handle_vmexit x0:guest regs x1:exit_reason sp =stack_top-32*8*/
pub fn arch_handle_exit(regs: &mut GeneralRegisters) -> ! {
    let mpidr = MPIDR_EL1.get();
    let _cpu_id = mpidr_to_cpuid(mpidr);
    trace!("cpu exit, exit_reason:{:#x?}", regs.exit_reason);
    match regs.exit_reason as u64 {
        ExceptionType::EXIT_REASON_EL1_IRQ | ExceptionType::EXIT_REASON_EL1_AARCH32_IRQ => {
            irqchip_handle_irq1()
        }
        ExceptionType::EXIT_REASON_EL1_ABORT | ExceptionType::EXIT_REASON_EL1_AARCH32_ABORT => {
            arch_handle_trap_el1(regs)
        }
        ExceptionType::EXIT_REASON_EL2_ABORT => arch_handle_trap_el2(regs),
        ExceptionType::EXIT_REASON_EL2_IRQ => irqchip_handle_irq2(),
        _ => arch_dump_exit(regs.exit_reason),
    }
    crate::device::irqchip::flush_current_guest_irqs();
    unsafe { vmreturn(regs as *const _ as usize) }
}

fn irqchip_handle_irq1() {
    trace!("irq from el1");
    gic_handle_irq();
}

fn irqchip_handle_irq2() {
    error!("irq not handle from el2");
    loop {}
}

fn arch_handle_trap_el1(regs: &mut GeneralRegisters) {
    let mut _ret = TrapReturn::TrapUnhandled;

    trace!(
        "arch_handle_trap ec={:#x?} elr={:#x?}",
        ESR_EL2.read(ESR_EL2::EC),
        ESR_EL2.read(ESR_EL2::ISS)
    );

    match ESR_EL2.read_as_enum(ESR_EL2::EC) {
        Some(ESR_EL2::EC::Value::HVC64) => handle_hvc(regs),
        Some(ESR_EL2::EC::Value::SMC64) => handle_smc(regs),
        Some(ESR_EL2::EC::Value::TrappedMsrMrs) => handle_sysreg(regs),
        Some(ESR_EL2::EC::Value::DataAbortLowerEL) => handle_dabt(regs),
        Some(ESR_EL2::EC::Value::InstrAbortLowerEL) => handle_iabt(regs),
        _ => {
            error!(
                "Unsupported Exception EC:{:#x?}!",
                ESR_EL2.read(ESR_EL2::EC)
            );
            error!("esr_el2: iss {:#x?}", ESR_EL2.read(ESR_EL2::ISS));
            loop {}
            // ret = TrapReturn::TrapUnhandled;
        }
    }
}

fn arch_handle_trap_el2(_regs: &mut GeneralRegisters) {
    let elr = ELR_EL2.get();
    let esr = ESR_EL2.get();
    let far = FAR_EL2.get();
    match ESR_EL2.read_as_enum(ESR_EL2::EC) {
        Some(ESR_EL2::EC::Value::HVC64) => {
            println!("EL2 Exception: HVC64 call, ELR_EL2: {:#x?}", ELR_EL2.get());
        }
        Some(ESR_EL2::EC::Value::SMC64) => {
            println!("EL2 Exception: SMC64 call, ELR_EL2: {:#x?}", ELR_EL2.get());
        }
        Some(ESR_EL2::EC::Value::DataAbortCurrentEL) => {
            println!(
                "EL2 Exception: Data Abort, ELR_EL2: {:#x?}, ESR_EL2: {:#x?}, FAR_EL2: {:#x?}",
                elr, esr, far
            );
            loop {}
        }
        Some(ESR_EL2::EC::Value::InstrAbortCurrentEL) => {
            println!(
                "EL2 Exception: Instruction Abort, ELR_EL2: {:#x?}, ESR_EL2: {:#x?},FAR_EL2: {:#x?}",
                elr, esr, far
            );
        }
        _ => {
            println!(
                "Unhandled EL2 Exception: EC={:#x?}",
                ESR_EL2.read(ESR_EL2::EC)
            );
        }
    }
    loop {}
}

fn handle_iabt(_regs: &mut GeneralRegisters) {
    let iss = ESR_EL2.read(ESR_EL2::ISS);
    let op = iss >> 6 & 0x1;
    let hpfar = read_sysreg!(HPFAR_EL2);
    let far = read_sysreg!(FAR_EL2);
    let address = (far & 0xfff) | (hpfar << 8);
    error!(
        "Failed to fetch instruction (op={}) at {:#x?}, ELR_EL2={:#x?}!",
        op,
        address,
        ELR_EL2.get()
    );
    loop {}
    // TODO: finish iabt handle
    // arch_skip_instruction(frame);
}

/// Returns the start and end of hvisor's physical memory range [hv_start, hv_end).
fn hvisor_mem_range() -> (usize, usize) {
    extern "C" {
        fn skernel();
        fn __hv_end();
    }
    (skernel as usize, __hv_end as usize)
}

/// Check if `addr` falls within hvisor's own physical memory range.
/// If true, print diagnostic suggesting the guest DTB/config is wrong.
fn check_fault_in_hvisor_mem(fault_addr: usize) -> bool {
    let (hv_start, hv_end) = hvisor_mem_range();
    if (hv_start..hv_end).contains(&fault_addr) {
        error!(
            "FAULT ADDRESS {:#x} is within hvisor's physical memory range [{:#x}, {:#x})",
            fault_addr, hv_start, hv_end,
        );
        error!(
            "LIKELY CAUSE: the guest device tree (DTB) or memory config \
             includes hvisor's physical address range."
        );
        error!(
            "FIX: ensure the guest's DTB and zone memory_regions exclude \
             the hvisor range [{:#x}, {:#x}).",
            hv_start, hv_end,
        );
        if is_this_root_zone() {
            error!("     For root zone: also check ROOT_ZONE_MEMORY_REGIONS in board.rs.");
        }
        true
    } else {
        false
    }
}

fn handle_dabt(regs: &mut GeneralRegisters) {
    let iss = ESR_EL2.read(ESR_EL2::ISS);
    let is_write = (iss >> 6 & 0x1) != 0;
    let srt = iss >> 16 & 0x1f;
    let sse = (iss >> 21 & 0x1) != 0;
    let sas = iss >> 22 & 0x3;

    let size = 1 << sas;
    let hpfar = read_sysreg!(HPFAR_EL2);
    let far = read_sysreg!(FAR_EL2);
    let address = (far & 0xfff) | (hpfar << 8);

    let mut mmio_access = MMIOAccess {
        address: address as _,
        size,
        is_write,
        value: if is_write && srt != 31 {
            regs.usr[srt as usize] as _
        } else {
            0
        },
    };

    trace!("handle_dabt: {:#x?}", mmio_access);

    match mmio_handle_access(&mut mmio_access) {
        Ok(_) => {
            if !is_write && srt != 31 {
                if sse {
                    mmio_access.value =
                        ((mmio_access.value << (32 - 8 * size)) as i32) as usize >> (32 - 8 * size);
                }
                regs.usr[srt as usize] = mmio_access.value as _;
            }
        }
        Err(e) => {
            check_fault_in_hvisor_mem(address as usize);
            error!("mmio_handle_access: {:#x?}", e);
            zone_error();
        }
    }
    //TODO finish dabt handle
    arch_skip_instruction(regs);
}

#[derive(Debug)]
struct SysRegEncoding {
    is_read: bool, // true = MRS, false = MSR
    op0: u8,
    op1: u8,
    crn: u8,
    crm: u8,
    op2: u8,
    rt: u8,
}

fn decode_sysreg(esr: u64) -> SysRegEncoding {
    let iss = esr.get_bits(0..=24);

    SysRegEncoding {
        is_read: iss.get_bit(0),
        op0: iss.get_bits(20..=21) as u8,
        op1: iss.get_bits(14..=16) as u8,
        crn: iss.get_bits(10..=13) as u8,
        crm: iss.get_bits(1..=4) as u8,
        op2: iss.get_bits(17..=19) as u8,
        rt: iss.get_bits(5..=9) as u8,
    }
}

fn is_icc_sgi1r_el1(sys: &SysRegEncoding) -> bool {
    !sys.is_read &&          // Must be MSR
        sys.op0 == 3 &&
        sys.op1 == 0 &&
        sys.crn == 12 &&
        sys.crm == 11 &&
        sys.op2 == 5
}

fn handle_sysreg(regs: &mut GeneralRegisters) {
    //send sgi
    trace!("esr_el2: iss {:#x?}", ESR_EL2.read(ESR_EL2::ISS));

    let esr = ESR_EL2.get();
    let sys = decode_sysreg(esr);

    if is_icc_sgi1r_el1(&sys) {
        trace!("handle sgi el1");
        let rt = sys.rt as usize;
        let val = if rt == 31 { 0 } else { regs.usr[rt] };
        trace!("esr_el2 rt{}: {:#x?}", rt, val);
        let sgi_id: u64 = (val & (0xf << 24)) >> 24;
        if !this_cpu_data().vcpu.state.is_running() {
            trace!("skip send sgi {:#x?}", sgi_id);
        } else {
            trace!("post guest sgi {:#x?}", sgi_id);
            ipi::handle_guest_sgi1r(val);
        }
        arch_skip_instruction(regs); //skip sgi write
    } else {
        error!("unhandled msr or mrs sys: {:#x?}", sys);
        loop {}
    }
}

fn handle_hvc(regs: &mut GeneralRegisters) {
    /*
    if ESR_EL2.read(ESR_EL2::ISS) != 0x4a48 {
        return;
    }
    */
    let (code, arg0, arg1) = (regs.usr[0], regs.usr[1], regs.usr[2]);
    let cpu_data = this_cpu_data();

    trace!(
        "HVC from CPU{},code:{:#x?},arg0:{:#x?},arg1:{:#x?}",
        cpu_data.id,
        code,
        arg0,
        arg1
    );
    let result = match HyperCall::new(cpu_data).hypercall(code as _, arg0, arg1) {
        Ok(ret) => ret as _,
        Err(e) => {
            error!("hypercall error: {:#?}", e);
            e.code()
        }
    };
    debug!("HVC result = {}", result);
    regs.usr[0] = result as _;
}

fn handle_smc(regs: &mut GeneralRegisters) {
    let (code, arg0, arg1, arg2) = (regs.usr[0], regs.usr[1], regs.usr[2], regs.usr[3]);
    //info!(
    //    "SMC from CPU{}, func_id:{:#x?}, arg0:{:#x?}, arg1:{:#x?}, arg2:{:#x?}",
    //    cpu_data.id, code, arg0, arg1, arg2
    //);
    let result = match code & SMC_TYPE_MASK {
        SmcType::ARCH_SC => handle_arch_smc(code),
        SmcType::STANDARD_SC => match u32::try_from(code) {
            Ok(func_id) => match handle_psci_smc(func_id, arg0, arg1, arg2) {
                Ok(result) => result,
                Err(e) => i64::from(e) as u64,
            },
            Err(_) => {
                warn!("unsupported smc standard service {:#x?}", code);
                ARM_SMCCC_NOT_SUPPORTED as u64
            }
        },
        SmcType::TOS_SC_START..=SmcType::TOS_SC_END | SmcType::SIP_SC => {
            let ret = smc_call(code, &regs.usr[1..18]);
            regs.usr[0] = ret[0];
            regs.usr[1] = ret[1];
            regs.usr[2] = ret[2];
            regs.usr[3] = ret[3];
            ret[0]
        }
        _ => {
            warn!("unsupported smc {:#x?}", code);
            ARM_SMCCC_NOT_SUPPORTED as u64
        }
    };
    regs.usr[0] = result;

    arch_skip_instruction(regs); //skip the smc ins
}

fn psci_emulate_features_info(func_id: u32) -> Result<u64, PsciError> {
    match func_id {
        PSCI_VERSION
        | PSCI_CPU_SUSPEND_32
        | PSCI_CPU_SUSPEND_64
        | PSCI_CPU_OFF
        | PSCI_CPU_ON_32
        | PSCI_CPU_ON_64
        | PSCI_AFFINITY_INFO_32
        | PSCI_AFFINITY_INFO_64
        | PSCI_FEATURES
        | arch::SMCCC_VERSION => Ok(0),
        _ => Err(PsciError::NotSupported),
    }
}

/// A pCPU id that belongs to the calling zone.
///
/// PSCI `target_cpu` / `target_affinity` arguments carry only the MPIDR
/// affinity fields, with all non-affinity bits required to be zero. Validate
/// the encoding and zone ownership once at the PSCI entry point instead of
/// trusting guest arguments in every handler.
struct ZoneCpuId(usize);

impl TryFrom<u64> for ZoneCpuId {
    type Error = PsciError;

    fn try_from(mpidr: u64) -> Result<Self, Self::Error> {
        if mpidr & !MPIDR_MASK != 0 {
            return Err(PsciError::InvalidParameters);
        }
        let cpu = try_mpidr_to_cpuid(mpidr).ok_or(PsciError::InvalidParameters)?;
        this_zone()
            .cpu_set()
            .contains_cpu(cpu)
            .then_some(Self(cpu))
            .ok_or(PsciError::InvalidParameters)
    }
}

/// PSCI 1.0+ deprecates affinity levels above 0; hvisor only supports level 0 (`All`).
fn parse_affinity_level(raw: u64) -> Result<LowestAffinityLevel, PsciError> {
    (raw == 0)
        .then_some(LowestAffinityLevel::All)
        .ok_or(PsciError::InvalidParameters)
}

fn psci_cpu_suspend(
    _power_state: u32,
    _entry_point: GuestPhysAddr,
    _context_id: u64,
) -> Result<u64, PsciError> {
    wfi();
    gic_handle_irq();
    Ok(0)
}

fn psci_emulate_cpu_on(
    cpu: ZoneCpuId,
    entry_point: GuestPhysAddr,
    _context_id: u64,
) -> Result<u64, PsciError> {
    info!("psci: try to wake up cpu {}", cpu.0);

    let target_data = get_cpu_data(cpu.0);
    let _lock = target_data.ctrl_lock.lock();

    if !target_data.vcpu.state.is_stopped() {
        error!("psci: cpu {} already on", cpu.0);
        return Err(PsciError::AlreadyOn);
    }

    target_data.cpu_on_entry = entry_point;
    target_data.vcpu.clear_irq_state();
    target_data.vcpu.state.store(VcpuState::Ready);
    send_event(cpu.0, SGI_IPI_ID as _, IPI_EVENT_WAKEUP);
    Ok(0)
}

fn psci_affinity_info(cpu: ZoneCpuId, _level: LowestAffinityLevel) -> Result<u64, PsciError> {
    let state = if get_cpu_data(cpu.0).vcpu.state.is_online() {
        AffinityState::On
    } else {
        AffinityState::Off
    };
    Ok(state as u64)
}

fn psci_system_reset() -> Result<u64, PsciError> {
    if !is_this_root_zone() {
        // SYSTEM_RESET resets the whole machine, not just the caller's
        // zone, so only the root zone is allowed to trigger it. The
        // function itself exists, the call is just not permitted, which
        // is DENIED rather than NOT_SUPPORTED.
        return Err(PsciError::Denied);
    }

    info!("root zone requested system reset, forwarding to EL3");
    // A real reset never returns. If it does, the machine is still
    // running, so report a failure instead of telling the guest the
    // reset succeeded. A PSCI error is passed through as-is.
    match psci::system_reset::<smccc::Smc>() {
        Ok(()) => {
            error!("system reset returned without resetting the machine");
            Err(PsciError::InternalFailure)
        }
        Err(e) => Err(e),
    }
}

fn psci_system_off() -> ! {
    let zone = this_zone();
    let zone_id = zone.id();
    let is_root = is_this_root_zone();

    for cpu_id in zone.cpu_set().iter_except(this_cpu_data().id) {
        let target_cpu = get_cpu_data(cpu_id);
        let _lock = target_cpu.ctrl_lock.lock();
        target_cpu.vcpu.clear_irq_state();
        target_cpu.zone = None;
        send_event(cpu_id, SGI_IPI_ID as _, IPI_EVENT_SHUTDOWN);
    }

    {
        let cpu_data = this_cpu_data();
        let _lock = cpu_data.ctrl_lock.lock();
        cpu_data.vcpu.clear_irq_state();
        cpu_data.zone = None;
    }
    drop(zone);
    remove_zone(zone_id);

    if is_root {
        psci::system_off::<smccc::Smc>().unwrap();
    }

    this_cpu_data().arch_cpu.idle();
}

fn handle_psci_smc(func_id: u32, arg0: u64, arg1: u64, arg2: u64) -> Result<u64, PsciError> {
    // Per SMCCC, SMC32 calls pass 32-bit arguments in W1-W3; ignore upper 32 bits.
    let (arg0, arg1, arg2) = if func_id & SMCCC_64_BIT == 0 {
        (
            u64::from(arg0 as u32),
            u64::from(arg1 as u32),
            u64::from(arg2 as u32),
        )
    } else {
        (arg0, arg1, arg2)
    };

    match func_id {
        PSCI_VERSION => Ok(u32::from(Version { major: 1, minor: 1 }) as u64),
        PSCI_CPU_SUSPEND_32 | PSCI_CPU_SUSPEND_64 => {
            psci_cpu_suspend(arg0 as u32, arg1 as GuestPhysAddr, arg2)
        }
        PSCI_CPU_OFF => todo!(),
        PSCI_CPU_ON_32 | PSCI_CPU_ON_64 => {
            psci_emulate_cpu_on(arg0.try_into()?, arg1 as GuestPhysAddr, arg2)
        }
        PSCI_AFFINITY_INFO_32 | PSCI_AFFINITY_INFO_64 => {
            psci_affinity_info(arg0.try_into()?, parse_affinity_level(arg1)?)
        }
        PSCI_MIGRATE_INFO_TYPE => Ok(MigrateType::MigrationNotRequired as u64),
        PSCI_FEATURES => psci_emulate_features_info(arg0 as u32),
        PSCI_SYSTEM_RESET => psci_system_reset(),
        PSCI_SYSTEM_OFF => psci_system_off(),
        _ => {
            warn!("unsupported smc standard service {:#x?}", func_id);
            Err(PsciError::NotSupported)
        }
    }
}

fn handle_arch_smc(code: u64) -> u64 {
    let Ok(func_id) = u32::try_from(code) else {
        warn!("unsupported ARM smc service {:#x?}", code);
        return ARM_SMCCC_NOT_SUPPORTED as u64;
    };
    match func_id {
        arch::SMCCC_VERSION => u32::from(arch::Version { major: 1, minor: 1 }) as u64,
        arch::SMCCC_ARCH_FEATURES => ARM_SMCCC_NOT_SUPPORTED as u64,
        _ => {
            warn!("unsupported ARM smc service {:#x?}", code);
            ARM_SMCCC_NOT_SUPPORTED as u64
        }
    }
}

fn arch_skip_instruction(_regs: &mut GeneralRegisters) {
    //ELR_EL2: ret address
    let mut pc = ELR_EL2.get();
    //ESR_EL2::IL exception instruction length
    let ins = match ESR_EL2.read(ESR_EL2::IL) {
        0 => 2, //16 bit ins
        1 => 4, //32 bit ins
        _ => 0,
    };
    //skip ins
    pc = pc + ins;
    ELR_EL2.set(pc);
}

fn arch_dump_exit(reason: u64) {
    //TODO hypervisor coredump
    error!("Unsupported Exit:{:#x?}, elr={:#x?}", reason, ELR_EL2.get());
    loop {}
}

#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "C" fn vmreturn(_gu_regs: usize) -> ! {
    core::arch::naked_asm!(
        "
        /* x0: guest registers */
        mov	sp, x0
        ldp	x1, x0, [sp], #16	/* x1 is the exit_reason */
        ldp	x1, x2, [sp], #16
        ldp	x3, x4, [sp], #16
        ldp	x5, x6, [sp], #16
        ldp	x7, x8, [sp], #16
        ldp	x9, x10, [sp], #16
        ldp	x11, x12, [sp], #16
        ldp	x13, x14, [sp], #16
        ldp	x15, x16, [sp], #16
        ldp	x17, x18, [sp], #16
        ldp	x19, x20, [sp], #16
        ldp	x21, x22, [sp], #16
        ldp	x23, x24, [sp], #16
        ldp	x25, x26, [sp], #16
        ldp	x27, x28, [sp], #16
        ldp	x29, x30, [sp], #16
        /*now el2 sp point to per cpu stack top*/
        eret                            //ret to el2_entry hvc #0 now,depend on ELR_EL2
        
    ",
    )
}
