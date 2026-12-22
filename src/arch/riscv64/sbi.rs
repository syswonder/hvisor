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
//! SBI call wrappers

use super::cpu::ArchCpu;
use crate::arch::cpu::hartid_to_cpuid;
#[cfg(isa_sstc)]
use crate::arch::csr::{write_csr, CSR_VSTIMECMP};
use crate::arch::vcpu::IRQ_VS_SOFT;
use crate::consts::{INVALID_ADDRESS, MAX_WAIT_TIMES};
use crate::cpu_data::{get_cpu_data, this_cpu_data, this_zone, VcpuState};
use crate::device::irqchip::GuestIrqSignal;
use crate::event::{send_event, IPI_EVENT_SHUTDOWN, IPI_EVENT_WAKEUP};
use crate::hypercall::{HyperCall, SGI_IPI_ID};
use crate::memory::{addr, MemFlags, PAGE_SIZE};
use crate::zone::{is_this_root_zone, release_zone};
use core::sync::atomic::{AtomicU8, Ordering};
#[cfg(not(isa_sstc))]
use riscv::register::sie;
#[cfg(not(isa_sstc))]
use riscv_h::register::hvip;
use sbi_rt::{HartMask, SbiRet};
use sbi_spec::binary::{
    RET_ERR_ALREADY_AVAILABLE, RET_ERR_FAILED, RET_ERR_INVALID_PARAM, RET_ERR_NOT_SUPPORTED,
    RET_SUCCESS,
};
use sbi_spec::{base, dbcn, hsm, legacy, rfnc, spi, srst, time};

// Reserved for hvisor-tool.
pub const EID_HVISOR: usize = 0x114514;

/// Request M-mode hardware A/D updates on the calling hart (SBI FWFT).
#[cfg(isa_svadu)]
pub(super) fn enable_pte_ad_updates() {
    const EID_FWFT: usize = 0x4657_4654;
    const PTE_AD_HW_UPDATING: usize = 4;
    let error: usize;
    unsafe {
        core::arch::asm!(
            "ecall",
            in("a7") EID_FWFT,
            in("a6") 0usize, // FWFT_SET
            inlateout("a0") PTE_AD_HW_UPDATING => error,
            inlateout("a1") 1usize => _,
            in("a2") 0usize, // Keep the setting unlocked.
        );
    }
    // Older firmware may already enable ADUE without implementing FWFT.
    if error != RET_SUCCESS && error != RET_ERR_NOT_SUPPORTED {
        warn!("SBI FWFT could not enable hardware PTE A/D updates: {error:#x}");
    }
}

// Hvisor supported SBI extensions.
pub const NUM_EXT: usize = 8;
pub const EXT_TABLE: [usize; NUM_EXT] = [
    base::EID_BASE,
    dbcn::EID_DBCN,
    time::EID_TIME,
    hsm::EID_HSM,
    spi::EID_SPI,
    rfnc::EID_RFNC,
    srst::EID_SRST,
    EID_HVISOR,
];

/// Use sbi call to putchar in console (qemu uart handler)
pub fn sbi_console_putchar(c: u8) {
    firmware_console_putchar(c as _);
}

/// Use sbi call to getchar from console (qemu uart handler)
pub fn sbi_console_getchar() -> Option<u8> {
    match firmware_console_getchar() {
        x if x <= 0xff => Some(x as _),
        _ => None,
    }
}

/// Console backend used for hvisor -> firmware traffic.
///
/// Legacy (EID `0x01`/`0x02`) is deprecated and missing from firmwares that
/// only implement DBCN (EID `0x4442434E`, e.g. RustSBI), so DBCN is preferred
/// and legacy is kept as the fallback.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum ConsoleBackend {
    Unprobed = 0,
    Dbcn = 1,
    Legacy = 2,
}

/// One-time DBCN probe result, shared by all harts.
static CONSOLE_BACKEND: AtomicU8 = AtomicU8::new(ConsoleBackend::Unprobed as u8);

/// Probe the firmware on first use and cache the backend.
///
/// Only DBCN is probed: `PROBE_EXTENSION(0x01)` reports legacy as available on
/// OpenSBI but not on RustSBI, so legacy is only ever a fallback.
fn console_backend() -> ConsoleBackend {
    let cached = CONSOLE_BACKEND.load(Ordering::Relaxed);
    if cached == ConsoleBackend::Dbcn as u8 {
        return ConsoleBackend::Dbcn;
    } else if cached == ConsoleBackend::Legacy as u8 {
        return ConsoleBackend::Legacy;
    }

    let probed = if sbi_rt::probe_extension(sbi_rt::Console).is_available() {
        ConsoleBackend::Dbcn
    } else {
        ConsoleBackend::Legacy
    };
    CONSOLE_BACKEND.store(probed as u8, Ordering::Relaxed);
    probed
}

/// Write one byte, returning the SBI call's `a0` value (`0` on success).
#[allow(deprecated)]
fn firmware_console_putchar(c: usize) -> usize {
    match console_backend() {
        ConsoleBackend::Dbcn => sbi_rt::console_write_byte(c as u8).error,
        ConsoleBackend::Legacy | ConsoleBackend::Unprobed => sbi_rt::legacy::console_putchar(c),
    }
}

/// Read one byte, returning the byte or `-1` when none is available.
#[allow(deprecated)]
fn firmware_console_getchar() -> usize {
    match console_backend() {
        ConsoleBackend::Dbcn => {
            // DBCN has no single byte read, and `console_read` takes a physical
            // address.
            let mut buf = [0u8; 1];
            let bytes = sbi_rt::Physical::new(
                buf.len(),
                crate::memory::addr::virt_to_phys(buf.as_mut_ptr() as usize),
                0,
            );
            let ret = sbi_rt::console_read(bytes);
            if ret.error == RET_SUCCESS && ret.value == buf.len() {
                buf[0] as usize
            } else {
                -1isize as usize
            }
        }
        ConsoleBackend::Legacy | ConsoleBackend::Unprobed => sbi_rt::legacy::console_getchar(),
    }
}

/// Handle SBI calls form VS mode, sscratch -> current_cpu
pub fn sbi_vs_handler(current_cpu: &mut ArchCpu) {
    // a7 encodes the SBI extension ID (EID)
    // a6 encodes the SBI function ID (FID)
    let eid: usize = current_cpu.x[17];
    let fid: usize = current_cpu.x[16];
    let sbi_ret;
    match eid {
        // Base Extension (SBI Spec Chapter 4)
        base::EID_BASE => {
            sbi_ret = sbi_base_handler(fid, current_cpu);
        }
        dbcn::EID_DBCN => {
            sbi_ret = sbi_dbcn_handler(fid, current_cpu);
        }
        // Timer Extension (SBI Spec Chapter 6)
        time::EID_TIME => {
            sbi_ret = sbi_time_handler(fid, current_cpu);
        }
        // Hart State Management (SBI Spec Chapter 9)
        hsm::EID_HSM => {
            sbi_ret = sbi_hsm_handler(fid, current_cpu);
        }
        // IPI Extension (SBI Spec Chapter 7)
        spi::EID_SPI => {
            sbi_ret = sbi_ipi_handler(fid, current_cpu);
        }
        // RFENCE Extension (SBI Spec Chapter 8)
        rfnc::EID_RFNC => {
            sbi_ret = sbi_rfence_handler(fid, current_cpu);
        }
        // System Reset Extension (SBI Spec Chapter 10)
        srst::EID_SRST => {
            sbi_ret = sbi_srst_handler(fid, current_cpu);
        }
        // Hvisor Extension (Hvisor Defined)
        EID_HVISOR => {
            sbi_ret = sbi_hvisor_handler(current_cpu);
        }
        // Note: hvisor don't suggest to use Legacy Extension.
        // But for compatibility, we still support some legacy SBI calls.
        // Guest EIDs stay 0x01/0x02; forward to the backend used for logging.
        legacy::LEGACY_CONSOLE_PUTCHAR => {
            sbi_ret = SbiRet {
                error: firmware_console_putchar(current_cpu.x[10]),
                value: 0,
            };
        }
        legacy::LEGACY_CONSOLE_GETCHAR => {
            sbi_ret = SbiRet {
                error: firmware_console_getchar(),
                value: 0,
            };
        }
        legacy::LEGACY_SET_TIMER => {
            sbi_ret = sbi_time_handler(time::SET_TIMER, current_cpu);
        }
        _ => {
            // Pass through SBI call
            warn!("Unsupported SBI extension {:#x} function {:#x}", eid, fid);
            sbi_ret = SbiRet {
                error: RET_ERR_NOT_SUPPORTED,
                value: 0,
            };
        }
    }
    // Write the return value back to the current_cpu
    // Note: for legacy SBI extensions, nothing is returned in a1 register.
    // For other SBI extensions, a0 is error code, a1 is return value.
    if eid > 0xF {
        // Legacy extensions are 0x0 ~ 0xF
        current_cpu.x[10] = sbi_ret.error as usize;
        current_cpu.x[11] = sbi_ret.value as usize;
    } else {
        // This SBI call returns 0 upon success or an implementation specific negative error code.
        current_cpu.x[10] = sbi_ret.error as usize;
    }
}

/// Handle the guest debug console using the same firmware backend as legacy SBI.
fn sbi_dbcn_handler(fid: usize, cpu: &ArchCpu) -> SbiRet {
    let read = match fid {
        dbcn::CONSOLE_WRITE_BYTE => {
            return if firmware_console_putchar(cpu.x[10] & 0xff) == RET_SUCCESS {
                SbiRet::success(0)
            } else {
                SbiRet::failed()
            };
        }
        dbcn::CONSOLE_WRITE => false,
        dbcn::CONSOLE_READ => true,
        _ => return SbiRet::not_supported(),
    };

    let len = cpu.x[10];
    let start = cpu.x[11];
    if cpu.x[12] != 0 || start.checked_add(len).is_none() {
        return SbiRet::invalid_param();
    }
    if len == 0 {
        return SbiRet::success(0);
    }

    let zone = this_zone();
    let guard = zone.read();
    let memory = guard.gpm();
    // RISC-V pt_init marks RAM executable and leaves device mappings non-executable.
    let access = if read {
        MemFlags::WRITE
    } else {
        MemFlags::READ
    };
    let mut valid = false;
    memory.for_each_region(|region| {
        valid |= region.flags.contains(MemFlags::EXECUTE | access)
            && start >= region.start
            && start + len <= region.start + region.size;
    });
    if !valid {
        return SbiRet::invalid_param();
    }

    let Ok((phys, _, _)) = (unsafe { memory.page_table_query(start) }) else {
        return SbiRet::invalid_param();
    };
    // SBI permits short transfers. Keep each call within one mapped page.
    let len = len.min(PAGE_SIZE - addr::page_offset(start));
    if console_backend() == ConsoleBackend::Dbcn {
        return if read {
            sbi_rt::console_read(sbi_rt::Physical::new(len, phys, 0))
        } else {
            sbi_rt::console_write(sbi_rt::Physical::new(len, phys, 0))
        };
    }

    let ptr = addr::phys_to_virt(phys) as *mut u8;
    for offset in 0..len {
        if read {
            let Some(byte) = sbi_console_getchar() else {
                return SbiRet::success(offset);
            };
            unsafe { ptr.add(offset).write_volatile(byte) };
        } else {
            let byte = unsafe { ptr.add(offset).read_volatile() };
            if firmware_console_putchar(byte as usize) != RET_SUCCESS {
                return SbiRet::failed();
            }
        }
    }
    SbiRet::success(len)
}

/// Handle the SBI System Reset Extension (SRST).
///
/// The root zone owns the machine, so its reset requests are forwarded to the
/// firmware. A non-root zone can only shut down its own virtual system: the
/// zone is torn down and the calling vCPU never returns to the guest.
/// Zone-scoped reboot is not implemented and reports `SBI_ERR_NOT_SUPPORTED`,
/// so a non-root guest can never reset the physical host.
fn sbi_srst_handler(fid: usize, cpu: &ArchCpu) -> SbiRet {
    if fid != srst::SYSTEM_RESET {
        warn!("SBI: unsupported sbi_srst_extension fid {:#x}", fid);
        return SbiRet::not_supported();
    }
    let reset_type = cpu.x[10];
    let reset_reason = cpu.x[11];
    if reset_type > srst::RESET_TYPE_WARM_REBOOT as usize
        || reset_reason > srst::RESET_REASON_SYSTEM_FAILURE as usize
    {
        return SbiRet::invalid_param();
    }
    info!(
        "SBI SRST: CPU{} requests system_reset type={} reason={}",
        cpu.cpuid, reset_type, reset_reason
    );
    if !is_this_root_zone() {
        if reset_type != srst::RESET_TYPE_SHUTDOWN as usize {
            warn!("SBI SRST: zone-scoped reboot is not supported");
            return SbiRet::not_supported();
        }
        shutdown_current_zone();
    }
    let ret = match (reset_type, reset_reason) {
        (0, 0) => sbi_rt::system_reset(sbi_rt::Shutdown, sbi_rt::NoReason),
        (0, 1) => sbi_rt::system_reset(sbi_rt::Shutdown, sbi_rt::SystemFailure),
        (1, 0) => sbi_rt::system_reset(sbi_rt::ColdReboot, sbi_rt::NoReason),
        (1, 1) => sbi_rt::system_reset(sbi_rt::ColdReboot, sbi_rt::SystemFailure),
        (2, 0) => sbi_rt::system_reset(sbi_rt::WarmReboot, sbi_rt::NoReason),
        (2, 1) => sbi_rt::system_reset(sbi_rt::WarmReboot, sbi_rt::SystemFailure),
        _ => unreachable!(),
    };
    if ret.error == RET_SUCCESS {
        // A successful system reset does not return. Reaching this point means
        // the firmware ignored the request, so do not report success.
        warn!("SBI SRST: firmware returned without resetting the machine");
        SbiRet::failed()
    } else {
        ret
    }
}

/// Tear down the calling non-root zone and park the calling vCPU.
///
/// This mirrors `hv_zone_shutdown`: every other vCPU in the zone is stopped
/// through `IPI_EVENT_SHUTDOWN`, then the zone is detached from its CPUs
/// before its irqchip, devices and zone entry are released. The calling vCPU
/// parks through `idle()` and never returns to the guest.
fn shutdown_current_zone() -> ! {
    let zone = this_zone();
    let zone_id = zone.id();
    let self_cpu = this_cpu_data().id;
    let cpus = zone.cpu_set();

    for cpu_id in cpus.iter_except(self_cpu) {
        let cpu_data = get_cpu_data(cpu_id);
        let _lock = cpu_data.ctrl_lock.lock();
        cpu_data.cpu_on_entry = INVALID_ADDRESS;
        cpu_data.vcpu.clear_irq_state();
        send_event(cpu_id, SGI_IPI_ID as _, IPI_EVENT_SHUTDOWN);
    }

    let mut count: usize = 0;
    while cpus.iter_except(self_cpu).any(|cpu_id| {
        let not_stopped = !get_cpu_data(cpu_id).vcpu.state.is_stopped();
        count += 1;
        if count > MAX_WAIT_TIMES {
            if not_stopped {
                error!("cpu {} cannot be shut down", cpu_id);
                return false;
            }
        }
        not_stopped
    }) {}

    for cpu_id in cpus.iter() {
        let cpu_data = get_cpu_data(cpu_id);
        let _lock = cpu_data.ctrl_lock.lock();
        cpu_data.cpu_on_entry = INVALID_ADDRESS;
        cpu_data.vcpu.clear_irq_state();
        cpu_data.zone = None;
    }

    release_zone(zone);
    info!("zone {} has been shutdown", zone_id);

    this_cpu_data().arch_cpu.idle();
}

/// Handle SBI Base Extension calls.
pub fn sbi_base_handler(fid: usize, current_cpu: &mut ArchCpu) -> SbiRet {
    let mut sbi_ret = SbiRet {
        error: RET_SUCCESS,
        value: 0,
    };
    match fid {
        base::GET_SBI_SPEC_VERSION => {
            // The minor number of the SBI specification is encoded in the low 24 bits
            // with the major number encoded in the next 7 bits.
            // Bit 31 must be 0 and is reserved for future expansion.
            sbi_ret.value = 0x0200_0000; // spec version 2.0
        }
        base::GET_SBI_IMPL_VERSION => {
            // The implementation ID is a 32-bit value that identifies the SBI implementation.
            // The implementation ID is defined by the SBI implementer.
            sbi_ret.value = sbi_rt::get_sbi_impl_version();
        }
        base::GET_SBI_IMPL_ID => {
            sbi_ret.value = sbi_rt::get_sbi_impl_id();
        }
        base::PROBE_EXTENSION => {
            // This function needs one arg(extension_id).
            let ext_id = current_cpu.x[10];
            // Returns 0 if the given SBI extension ID (EID) is not available or 1 if it is available
            // unless defined as any other non-zero value by the implementation.
            if EXT_TABLE.contains(&ext_id) {
                sbi_ret.value = ext_id;
            }
        }
        base::GET_MVENDORID => {
            // Return a value that is legal for the mvendorid CSR and 0 is always a legal value for this CSR.
            sbi_ret.value = sbi_rt::get_mvendorid();
        }
        base::GET_MARCHID => {
            // Return a value that is legal for the marchid CSR and 0 is always a legal value for this CSR.
            sbi_ret.value = sbi_rt::get_marchid();
        }
        base::GET_MIMPID => {
            // Return a value that is legal for the mimpid CSR and 0 is always a legal value for this CSR.
            sbi_ret.value = sbi_rt::get_mimpid();
        }
        _ => {
            sbi_ret.error = RET_ERR_NOT_SUPPORTED;
            warn!("SBI: unsupported sbi_base_extension fid {:#x}", fid);
        }
    }
    sbi_ret
}

/// SBI Set Timer handler
pub fn sbi_time_handler(fid: usize, current_cpu: &mut ArchCpu) -> SbiRet {
    if fid != time::SET_TIMER {
        warn!("SBI: unsupported sbi_time_extension fid {:#x}", fid);
        return SbiRet {
            error: RET_ERR_NOT_SUPPORTED,
            value: 0,
        };
    }
    let stime_value = current_cpu.x[10];
    // `cfg(isa_sstc)` describes whether the host platform supports Sstc
    // and can safely access vstimecmp.
    #[cfg(isa_sstc)]
    {
        // HS-mode can program the guest timer whenever the platform supports
        // Sstc. `ArchCpu.sstc` only controls whether VS-mode may access
        // vstimecmp directly through HENVCFG.STCE.
        write_csr!(CSR_VSTIMECMP, stime_value);
        SbiRet {
            error: RET_SUCCESS,
            value: 0,
        }
    }

    #[cfg(not(isa_sstc))]
    {
        // The host platform lacks Sstc. Let hvisor receive the timer interrupt
        // and inject a virtual timer interrupt into the guest.
        sbi_rt::set_timer(stime_value as _);
        unsafe {
            // clear guest timer interrupt pending
            hvip::clear_vstip();
            // enable timer interrupt
            sie::set_stimer();
        }
        SbiRet {
            error: RET_SUCCESS,
            value: 0,
        }
    }
}

/// SBI Hart State Management handler.
pub fn sbi_hsm_handler(fid: usize, current_cpu: &mut ArchCpu) -> SbiRet {
    let mut sbi_ret = SbiRet {
        error: RET_SUCCESS,
        value: 0,
    };
    match fid {
        hsm::HART_START => {
            // hsm start
            sbi_ret = sbi_hsm_start_handler(current_cpu);
        }
        hsm::HART_STOP => {
            // Todo: support hart stop.
            sbi_ret.error = RET_ERR_NOT_SUPPORTED;
            warn!("SBI: unsupported sbi_hsm_hart_stop");
        }
        hsm::HART_GET_STATUS => {
            // Todo: support hart get status.
            sbi_ret.error = RET_ERR_NOT_SUPPORTED;
            warn!("SBI: unsupported sbi_hsm_hart_get_status");
        }
        hsm::HART_SUSPEND => {
            // Todo: support hart suspend.
            sbi_ret.error = RET_ERR_NOT_SUPPORTED;
            // warn!("SBI: unsupported sbi_hsm_hart_suspend");
        }
        _ => {
            sbi_ret.error = RET_ERR_NOT_SUPPORTED;
            warn!("SBI: unsupported sbi_hsm_extension fid {:#x}", fid);
        }
    }
    sbi_ret
}

/// SBI Hart State Management start handler.
pub fn sbi_hsm_start_handler(current_cpu: &mut ArchCpu) -> SbiRet {
    let mut sbi_ret = SbiRet {
        error: RET_SUCCESS,
        value: 0,
    };
    // convert to hvisor's logical cpuid
    let Some(cpuid) = hartid_to_cpuid(current_cpu.x[10]) else {
        sbi_ret.error = RET_ERR_INVALID_PARAM;
        return sbi_ret;
    };
    let start_addr = current_cpu.x[11];
    let opaque = current_cpu.x[12];
    if cpuid == current_cpu.cpuid {
        sbi_ret.error = RET_ERR_ALREADY_AVAILABLE;
    } else {
        info!(
            "SBI: try to wake up cpu {} run@ {:#x}, opaque@ {:#x}",
            cpuid, start_addr, opaque
        );
        let target_cpu = get_cpu_data(cpuid);
        let _lock = target_cpu.ctrl_lock.lock();
        if !target_cpu.vcpu.state.is_stopped() {
            sbi_ret.error = RET_ERR_FAILED;
        } else {
            target_cpu.cpu_on_entry = start_addr;
            target_cpu.dtb_ipa = opaque;
            target_cpu.vcpu.state.store(VcpuState::Ready);
            send_event(cpuid, 0, IPI_EVENT_WAKEUP);
        }
        drop(_lock);
    }
    sbi_ret
}

/// SBI IPI handler.
pub fn sbi_ipi_handler(fid: usize, current_cpu: &mut ArchCpu) -> SbiRet {
    if fid != spi::SEND_IPI {
        warn!("SBI: unsupported sbi_ipi_extension fid {:#x}", fid);
        return SbiRet {
            error: RET_ERR_NOT_SUPPORTED,
            value: 0,
        };
    }
    // unsigned long hart_mask is a scalar bit-vector containing hartids
    // unsigned long hart_mask_base is the starting hartid from which the bit-vector must be computed.
    let hart_mask = current_cpu.x[10];
    let hart_mask_base = current_cpu.x[11];
    let hart_mask_bits = HartMask::from_mask_base(hart_mask, hart_mask_base);
    for hart_id in 0..64 {
        // hart_mask is 64 bits
        if hart_mask_bits.has_bit(hart_id) {
            let Some(cpu_id) = hartid_to_cpuid(hart_id) else {
                return SbiRet {
                    error: RET_ERR_INVALID_PARAM,
                    value: 0,
                };
            };
            if !crate::device::irqchip::post_guest_irq(
                cpu_id,
                IRQ_VS_SOFT,
                None,
                GuestIrqSignal::Edge,
            ) {
                warn!("SBI: failed to post IPI to hart {}", hart_id);
            }
        }
    }
    SbiRet {
        error: RET_SUCCESS,
        value: 0,
    }
}

/// SBI RFENCE handler.
pub fn sbi_rfence_handler(fid: usize, current_cpu: &mut ArchCpu) -> SbiRet {
    let mut sbi_ret = SbiRet {
        error: RET_SUCCESS,
        value: 0,
    };
    let hart_mask = current_cpu.x[10];
    let hart_mask_base = current_cpu.x[11];
    let start_addr = current_cpu.x[12];
    let size = current_cpu.x[13];
    let asid = current_cpu.x[14];
    let hart_mask_bits = HartMask::from_mask_base(hart_mask, hart_mask_base);
    match fid {
        rfnc::REMOTE_FENCE_I => {
            // Instructs remote harts to execute FENCE.I instruction.
            sbi_ret = sbi_rt::remote_fence_i(hart_mask_bits);
        }
        rfnc::REMOTE_SFENCE_VMA => {
            // Instruct the remote harts to execute one or more HFENCE.VVMA instructions, covering the range of
            // guest virtual addresses between start_addr and start_addr + size for current VMID (in hgatp CSR) of
            // calling hart.
            sbi_ret = sbi_rt::remote_hfence_vvma(hart_mask_bits, start_addr, size);
        }
        rfnc::REMOTE_SFENCE_VMA_ASID => {
            // Instruct the remote harts to execute one or more HFENCE.VVMA instructions, covering the range of
            // guest virtual addresses between start_addr and start_addr + size for the given ASID and current
            // VMID (in hgatp CSR) of calling hart.
            sbi_ret = sbi_rt::remote_hfence_vvma_asid(hart_mask_bits, start_addr, size, asid);
        }
        _ => {
            sbi_ret.error = RET_ERR_NOT_SUPPORTED;
            warn!("SBI: unsupported sbi_rfence_extension fid {:#x}", fid);
        }
    }
    sbi_ret
}

/// SBI hvisor handler.
pub fn sbi_hvisor_handler(current_cpu: &mut ArchCpu) -> SbiRet {
    // Todo: according SBI spec, use a6 instead of a0 to transfer code is more reasonable.
    let (code, arg0, arg1) = (current_cpu.x[10], current_cpu.x[11], current_cpu.x[12]);
    let cpu_data = this_cpu_data();
    debug!(
        "Hvisor ecall from CPU{},code: {:#x?}, arg0: {:#x?}, arg1: {:#x?}",
        cpu_data.id, code, arg0, arg1
    );
    // Handle hvisor related hypercall.
    let result = HyperCall::new(cpu_data).hypercall(code as _, arg0 as _, arg1 as _);
    match result {
        Ok(ret) => SbiRet {
            error: RET_SUCCESS,
            value: ret as _,
        },
        Err(e) => {
            error!("Hvisor ecall error: {:#x?}", e);
            SbiRet {
                error: RET_ERR_FAILED,
                value: e.code() as _,
            }
        }
    }
}
