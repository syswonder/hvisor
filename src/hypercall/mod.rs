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
#![allow(dead_code)]
#![allow(unreachable_patterns)]

use crate::config::{HvZoneBootMode, HvZoneConfig};
use crate::consts::{INVALID_ADDRESS, PAGE_SIZE};
use crate::cpu_data::{get_cpu_data, wait_for_cpu_stop, PerCpu, VcpuState};
use crate::device::virtio_trampoline::{
    VirtioPCIHypercallOp, VIRTIO_BRIDGE, VIRTIO_PCI_BRIDGE, VIRTIO_PCI_HYPERCALL_VERSION,
};
use crate::error::HvResult;
use crate::zone::{
    add_zone, all_zones_info, clear_zone_boot_mode, find_zone, is_this_root_zone, remove_zone,
    resolve_guest_ram, set_zone_boot_mode, zone_create, zone_instance_active, ZoneInfo,
    ZoneRamRequest,
};
#[cfg(any(target_arch = "riscv64", target_arch = "x86_64"))]
use crate::zone::{IrqLifecycleGuard, IrqPostGuard};

use crate::event::{
    clear_events, send_event, IPI_EVENT_SHUTDOWN, IPI_EVENT_VIRTIO_PCI_DONE, IPI_EVENT_WAKEUP,
};
use core::convert::TryFrom;
use numeric_enum_macro::numeric_enum;

numeric_enum! {
    #[repr(u64)]
    #[derive(Debug, Eq, PartialEq, Copy, Clone)]
    pub enum HyperCallCode {
        HvVirtioInit = 0,
        HvVirtioInjectIrq = 1,
        HvVirtioGetIrq = 86,
        HvZoneStart = 2,
        HvZoneShutdown = 3,
        HvZoneList = 4,
        HvClearInjectIrq = 11,
        HvIvcInfo = 5,
        HvConfigCheck = 6,
        HvVirtioPCI = 7,
        HvZoneSetBootMode = 8,
        HvGetEcamBase = 9,
        HvZoneResolveRam = 12,
        HvZoneOwnerActive = 13,
    }
}
#[cfg(target_arch = "loongarch64")]
pub const SGI_IPI_ID: u64 = crate::arch::ipi::HVISOR_EVENT_DOORBELL as u64;
#[cfg(not(target_arch = "loongarch64"))]
pub const SGI_IPI_ID: u64 = 7;

pub type HyperCallResult = HvResult<usize>;

pub struct HyperCall<'a> {
    cpu_data: &'a mut PerCpu,
}

impl<'a> HyperCall<'a> {
    pub fn new(cpu_data: &'a mut PerCpu) -> Self {
        Self { cpu_data }
    }

    pub fn hypercall(&mut self, code: u64, arg0: u64, arg1: u64) -> HyperCallResult {
        let code = match HyperCallCode::try_from(code) {
            Ok(code) => code,
            Err(_) => {
                warn!("hypercall id={} unsupported!", code);
                return Ok(0);
            }
        };
        debug!(
            "hypercall: code={:?}, arg0={:#x}, arg1={:#x}",
            code, arg0, arg1
        );
        unsafe {
            match code {
                HyperCallCode::HvVirtioInit => self.hv_virtio_init(arg0),
                HyperCallCode::HvVirtioInjectIrq => self.hv_virtio_inject_irq(),
                HyperCallCode::HvVirtioGetIrq => self.hv_virtio_get_irq(arg0 as *mut u32),
                HyperCallCode::HvZoneStart => {
                    self.hv_zone_start(&*(arg0 as *const HvZoneConfig), arg1)
                }
                HyperCallCode::HvZoneShutdown => self.hv_zone_shutdown(arg0),
                HyperCallCode::HvZoneList => self.hv_zone_list(&mut *(arg0 as *mut ZoneInfo), arg1),
                HyperCallCode::HvClearInjectIrq => {
                    self.hv_virtio_deassert_irq(arg0 as usize, arg1 as usize)
                }
                HyperCallCode::HvIvcInfo => self.hv_ivc_info(arg0),
                HyperCallCode::HvConfigCheck => self.hv_zone_config_check(arg0 as *mut u64),
                HyperCallCode::HvVirtioPCI => self.hv_virtio_pci(arg0, arg1),
                HyperCallCode::HvZoneSetBootMode => self.hv_zone_set_boot_mode(arg0, arg1),
                HyperCallCode::HvGetEcamBase => self.hv_get_ecam_base(arg0 as *mut u64),
                HyperCallCode::HvZoneResolveRam => self.hv_zone_resolve_ram(arg0),
                HyperCallCode::HvZoneOwnerActive => self.hv_zone_owner_active(arg0, arg1),
                _ => {
                    warn!("hypercall id={} unsupported!", code as u64);
                    Ok(0)
                }
            }
        }
    }

    // only root zone calls the function and set virtio shared region between el1 and el2.
    fn hv_virtio_init(&mut self, shared_region_addr: u64) -> HyperCallResult {
        info!(
            "handle hvc init virtio, shared_region_addr = {:#x?}",
            shared_region_addr
        );
        if !is_this_root_zone() {
            return hv_result_err!(EPERM, "Init virtio over non-root zones: unsupported!");
        }
        let shared_region_addr_pa = self.hv_get_real_pa(shared_region_addr) as usize;
        assert!(shared_region_addr_pa % PAGE_SIZE == 0);
        // let offset = shared_region_addr_pa & (PAGE_SIZE - 1);
        // memory::hv_page_table()
        // 	.write()
        // 	.insert(MemoryRegion::new_with_offset_mapper(
        // 		HVISOR_DEVICE_REGION_BASE,
        // 		shared_region_addr as _,
        // 		PAGE_SIZE,
        // 		MemFlags::READ | MemFlags::WRITE,
        // 	))?;
        // TODO: flush tlb
        VIRTIO_BRIDGE.set_base_addr(shared_region_addr_pa as _);
        info!("hvisor device region base is {:#x?}", shared_region_addr_pa);

        HyperCallResult::Ok(0)
    }

    // Inject virtio device's irq to non root when a virtio device finishes one IO request. Only root zone calls.
    fn hv_virtio_inject_irq(&mut self) -> HyperCallResult {
        trace!("hv_virtio_inject_irq: hypercall for trigger target cpu to inject irq");
        if !is_this_root_zone() {
            return hv_result_err!(
                EPERM,
                "Virtio send irq operation over non-root zones: unsupported!"
            );
        }
        #[cfg(any(target_arch = "riscv64", target_arch = "x86_64"))]
        let irq_post = IrqPostGuard::lock();
        let mut res_agent = VIRTIO_BRIDGE.res_agent();
        while !res_agent.is_empty() {
            let (_res_front, irq_id, target_zone) = res_agent.peek_front();
            let Some(zone) = find_zone(target_zone as _) else {
                res_agent.advance_front();
                continue;
            };
            // Reuse `zone`: a second lookup may panic if the zone is shut down.
            #[cfg(any(target_arch = "aarch64", target_arch = "loongarch64"))]
            let target_cpu = zone.read().cpu_set().first_cpu().unwrap();
            #[cfg(any(target_arch = "riscv64", target_arch = "x86_64"))]
            drop(zone);

            #[cfg(target_arch = "loongarch64")]
            {
                crate::device::irqchip::ls7a2000::post_guest_hwi(target_cpu, irq_id as usize, true);
                res_agent.advance_front();
                continue;
            }

            #[cfg(target_arch = "aarch64")]
            {
                crate::device::irqchip::post_guest_spi(target_cpu, irq_id as usize);
                res_agent.advance_front();
                continue;
            }

            #[cfg(target_arch = "x86_64")]
            {
                crate::device::irqchip::pic::ioapic::ioapic_set_line(
                    &irq_post,
                    target_zone as usize,
                    irq_id as usize,
                    true,
                );
                res_agent.advance_front();
                continue;
            }

            #[cfg(target_arch = "riscv64")]
            {
                #[cfg(plic)]
                let pulsed = crate::device::irqchip::plic::vplic_pulse(
                    &irq_post,
                    target_zone as usize,
                    irq_id as usize,
                );
                #[cfg(aia)]
                let pulsed = crate::device::irqchip::aia::vaplic_pulse(
                    &irq_post,
                    target_zone as usize,
                    irq_id as usize,
                );
                if !pulsed {
                    warn!("virtio: drop irq {} for zone {}", irq_id, target_zone);
                }
                res_agent.advance_front();
                continue;
            }
        }
        drop(res_agent);
        HyperCallResult::Ok(0)
    }

    pub fn hv_zone_set_boot_mode(
        &mut self,
        boot_mode_ipa: u64,
        boot_mode_size: u64,
    ) -> HyperCallResult {
        if !is_this_root_zone() {
            return hv_result_err!(
                EPERM,
                "Set zone boot mode over non-root zones: unsupported!"
            );
        }
        if boot_mode_size != core::mem::size_of::<HvZoneBootMode>() as _ {
            return hv_result_err!(
                EINVAL,
                format!(
                    "hv_zone_set_boot_mode: config size should be {} bytes, but got {}",
                    core::mem::size_of::<HvZoneBootMode>(),
                    boot_mode_size
                )
            );
        }

        let boot_mode_pa = self.hv_get_real_pa(boot_mode_ipa);
        let boot_mode = unsafe { &*(boot_mode_pa as *const HvZoneBootMode) };
        if boot_mode.zone_id == 0 {
            return hv_result_err!(EINVAL, "boot mode is not supported for the root zone");
        }

        set_zone_boot_mode(boot_mode.zone_id as usize, *boot_mode);
        info!(
            "hv_zone_set_boot_mode: zone_id={}, multiboot_enabled={}, info_paddr={:#x}",
            boot_mode.zone_id, boot_mode.multiboot_enabled, boot_mode.multiboot_info_paddr
        );
        HyperCallResult::Ok(0)
    }

    fn hv_virtio_deassert_irq(&mut self, target_zone: usize, irq_id: usize) -> HyperCallResult {
        if !is_this_root_zone() {
            return hv_result_err!(
                EPERM,
                "Virtio deassert operation over non-root zones: unsupported!"
            );
        }
        #[cfg(target_arch = "x86_64")]
        let irq_post = IrqPostGuard::lock();
        let Some(zone) = find_zone(target_zone) else {
            return hv_result_err!(EINVAL, format!("zone {} does not exist", target_zone));
        };
        // Reuse `zone`: a second lookup may panic if the zone is shut down.
        #[cfg(target_arch = "loongarch64")]
        let target_cpu = zone.read().cpu_set().first_cpu().unwrap();
        #[cfg(not(target_arch = "loongarch64"))]
        drop(zone);

        #[cfg(target_arch = "loongarch64")]
        {
            if !crate::device::irqchip::ls7a2000::post_guest_hwi(target_cpu, irq_id, false) {
                return hv_result_err!(
                    EINVAL,
                    format!(
                        "invalid LoongArch guest HWI {} for zone {}",
                        irq_id, target_zone
                    )
                );
            }
            return HyperCallResult::Ok(0);
        }

        #[cfg(target_arch = "x86_64")]
        {
            if !crate::device::irqchip::pic::ioapic::ioapic_set_line(
                &irq_post,
                target_zone,
                irq_id,
                false,
            ) {
                return hv_result_err!(EINVAL, format!("invalid x86 IOAPIC pin {}", irq_id));
            }
            return HyperCallResult::Ok(0);
        }

        #[cfg(any(target_arch = "aarch64", target_arch = "riscv64"))]
        hv_result_err!(
            ENOSYS,
            "per-IRQ Virtio deassert is not implemented on this architecture"
        )
    }

    pub fn hv_zone_start(&mut self, config: &HvZoneConfig, config_size: u64) -> HyperCallResult {
        let config_ipa = config as *const HvZoneConfig as u64;
        let config_pa = self.hv_get_real_pa(config_ipa);
        let config = unsafe { &*(config_pa as *const HvZoneConfig) };

        info!("hv_zone_start: config: {:#x?},pa:{:#x}", config, config_pa);
        if !is_this_root_zone() {
            return hv_result_err!(
                EPERM,
                "Start zone operation over non-root zones: unsupported!"
            );
        }
        if config_size != core::mem::size_of::<HvZoneConfig>() as _ {
            return hv_result_err!(
                EINVAL,
                format!(
                    "hv_zone_start: config size should be {} bytes, but got {}",
                    core::mem::size_of::<HvZoneConfig>(),
                    config_size
                )
            );
        }
        #[cfg(any(target_arch = "riscv64", target_arch = "x86_64"))]
        let irq_lifecycle = IrqLifecycleGuard::lock();
        let zone_result = zone_create(config);
        clear_zone_boot_mode(config.zone_id as usize);
        let zone = zone_result?;
        let boot_cpu = zone.read().cpu_set().first_cpu().unwrap();

        let target_data = get_cpu_data(boot_cpu as _);
        let _lock = target_data.ctrl_lock.lock();

        if target_data.vcpu.state.is_stopped() {
            info!("boot_cpu: {}", boot_cpu);
            target_data.vcpu.clear_irq_state();
            #[cfg(target_arch = "x86_64")]
            {
                zone.read().cpu_set().iter().for_each(|cpu_id| {
                    crate::device::irqchip::pic::clear_vectors(cpu_id);
                });
                crate::device::irqchip::pic::ioapic::ioapic_reset(
                    &irq_lifecycle,
                    config.zone_id as usize,
                );
            }
            target_data.vcpu.state.store(VcpuState::Ready);
        } else {
            error!("hv_zone_start: cpu {} already on", boot_cpu);
            return hv_result_err!(EBUSY);
        };
        add_zone(zone);
        #[cfg(any(target_arch = "riscv64", target_arch = "x86_64"))]
        drop(irq_lifecycle);
        send_event(boot_cpu, SGI_IPI_ID as _, IPI_EVENT_WAKEUP);
        drop(_lock);
        HyperCallResult::Ok(0)
    }

    fn hv_zone_shutdown(&mut self, zone_id: u64) -> HyperCallResult {
        info!("handle hvc zone shutdown, id={}", zone_id);
        if !is_this_root_zone() {
            return hv_result_err!(
                EPERM,
                "Shutdown zone operation over non-root zones: unsupported!"
            );
        }
        if zone_id == 0 {
            return hv_result_err!(EINVAL);
        }
        let zone = match find_zone(zone_id as _) {
            Some(zone) => zone,
            _ => {
                return hv_result_err!(
                    EINVAL,
                    format!("Shutdown zone: zone {} not found!", zone_id)
                )
            }
        };
        if !zone.begin_stop() {
            return hv_result_err!(EBUSY, "Zone shutdown already in progress");
        }
        let cpus = zone.cpu_set();
        for cpu_id in cpus.iter() {
            let cpu = get_cpu_data(cpu_id);
            let _lock = cpu.ctrl_lock.lock();
            cpu.cpu_on_entry = INVALID_ADDRESS;
            #[cfg(target_arch = "loongarch64")]
            cpu.vcpu.clear_irq_state();
            if !cpu.vcpu.state.is_stopped() {
                send_event(cpu_id, SGI_IPI_ID as _, IPI_EVENT_SHUTDOWN);
            }
        }

        for cpu_id in cpus.iter() {
            if !wait_for_cpu_stop(cpu_id) {
                zone.cancel_stop();
                return hv_result_err!(EBUSY, "Timed out waiting for a vCPU to stop");
            }
        }

        #[cfg(any(target_arch = "riscv64", target_arch = "x86_64"))]
        let irq_lifecycle = IrqLifecycleGuard::lock();
        #[cfg(target_arch = "x86_64")]
        crate::device::irqchip::pic::ioapic::ioapic_begin_shutdown(zone_id as usize);
        #[cfg(any(target_arch = "riscv64", target_arch = "x86_64"))]
        zone.arch_irqchip_reset(&irq_lifecycle);
        #[cfg(not(any(target_arch = "riscv64", target_arch = "x86_64")))]
        zone.arch_irqchip_reset();
        zone.release_devices();

        for cpu_id in cpus.iter() {
            let cpu = get_cpu_data(cpu_id);
            let _lock = cpu.ctrl_lock.lock();
            clear_events(cpu_id);
            cpu.vcpu.clear_irq_state();
            #[cfg(target_arch = "x86_64")]
            crate::device::irqchip::pic::clear_vectors(cpu_id);
            cpu.zone = None;
        }
        drop(zone);
        remove_zone(zone_id as _);
        info!("zone {} has been shutdown", zone_id);
        HyperCallResult::Ok(0)
    }

    fn hv_zone_list(&mut self, zones: *mut ZoneInfo, cnt: u64) -> HyperCallResult {
        if zones.is_null() {
            return hv_result_err!(EINVAL, "hv_zone_list: zones is null");
        }
        let zones_info = all_zones_info();
        let zones_ipa = zones as u64;
        let zones_pa = self.hv_get_real_pa(zones_ipa);
        let zones = zones_pa as *mut ZoneInfo;
        let slice = unsafe { core::slice::from_raw_parts_mut(zones, cnt as usize) };

        // #[cfg(target_arch = "loongarch64")]
        // let slice = unsafe {
        //     core::slice::from_raw_parts_mut(
        //         (zones as u64 | crate::arch::mm::LOONGARCH64_CACHED_DMW_PREFIX) as *mut ZoneInfo,
        //         cnt as usize,
        //     )
        // };

        for (i, zone_info) in slice.iter_mut().enumerate() {
            if i < zones_info.len() {
                *zone_info = zones_info[i].clone();
            } else {
                break;
            }
        }

        HyperCallResult::Ok(core::cmp::min(cnt as _, zones_info.len()))
    }

    fn hv_zone_owner_active(&mut self, zone_id: u64, generation: u64) -> HyperCallResult {
        if !is_this_root_zone() {
            return hv_result_err!(EPERM, "Only the root zone can query zone ownership");
        }
        let generation = u32::try_from(generation).map_err(|_| hv_err!(EINVAL))?;
        Ok(zone_instance_active(zone_id as usize, generation) as usize)
    }

    fn hv_zone_resolve_ram(&mut self, request: u64) -> HyperCallResult {
        if !is_this_root_zone() {
            return hv_result_err!(EPERM, "Only the root zone can resolve zone RAM");
        }

        // The root driver supplies an aligned, physically contiguous request.
        let pa = self.hv_get_real_pa(request) as usize;
        let ptr = crate::memory::addr::phys_to_virt(pa) as *mut ZoneRamRequest;
        let mut req = unsafe { ptr.read_volatile() };
        req.pa = resolve_guest_ram(req.zone_id as usize, req.zone_generation, req.ipa, req.len)
            .ok_or_else(|| hv_err!(EFAULT, "DMA range is outside the owning zone's RAM"))?;
        unsafe { ptr.write_volatile(req) };
        Ok(0)
    }

    fn hv_virtio_pci(&mut self, arg0: u64, arg1: u64) -> HyperCallResult {
        const VIRTIO_PCI_INIT: u64 = 0;
        const VIRTIO_PCI_DOORBELL: u64 = 1;
        const VIRTIO_PCI_DEINIT: u64 = 2;
        const VIRTIO_PCI_GET_VERSION: u64 = 3;

        if !is_this_root_zone() {
            return hv_result_err!(
                EPERM,
                "Virtio PCI operation over non-root zones: unsupported!"
            );
        }

        match arg0 {
            VIRTIO_PCI_INIT => {
                let shared_pci_region_addr_pa = self.hv_get_real_pa(arg1) as usize;
                assert!(shared_pci_region_addr_pa % PAGE_SIZE == 0);
                let mut bridge = VIRTIO_PCI_BRIDGE.lock();
                let version = unsafe { (shared_pci_region_addr_pa as *const u16).read_volatile() };
                if version != VIRTIO_PCI_HYPERCALL_VERSION {
                    return hv_result_err!(
                        EINVAL,
                        format!(
                            "Virtio PCI hypercall version mismatch: expect {}, got {}",
                            VIRTIO_PCI_HYPERCALL_VERSION, version
                        )
                    );
                }
                bridge.init(shared_pci_region_addr_pa);
                HyperCallResult::Ok(0)
            }
            VIRTIO_PCI_DEINIT => {
                let addr = self.hv_get_real_pa(arg1) as usize;
                VIRTIO_PCI_BRIDGE.lock().deinit(addr)?;
                HyperCallResult::Ok(0)
            }
            VIRTIO_PCI_GET_VERSION => Ok(VIRTIO_PCI_HYPERCALL_VERSION as usize),
            VIRTIO_PCI_DOORBELL => {
                let mut bridge = VIRTIO_PCI_BRIDGE.lock();
                if !bridge.is_initialized() {
                    return hv_result_err!(ENODEV, "VirtIO PCI bridge is not initialized");
                }
                let info = bridge.hypercall_info();
                if info.version != VIRTIO_PCI_HYPERCALL_VERSION {
                    return hv_result_err!(
                        EINVAL,
                        format!(
                            "Virtio PCI hypercall version mismatch: expect {}, got {}",
                            VIRTIO_PCI_HYPERCALL_VERSION, info.version
                        )
                    );
                }

                let op = VirtioPCIHypercallOp::try_from(info.op).map_err(|_| {
                    hv_err!(
                        EINVAL,
                        format!("Unknown virtio pci hypercall op {}", info.op)
                    )
                })?;

                match op {
                    VirtioPCIHypercallOp::None | VirtioPCIHypercallOp::ConfigReqComplete => {
                        HyperCallResult::Ok(0)
                    }
                    VirtioPCIHypercallOp::DataReqComplete => {
                        if let Some(cpu) = bridge.complete_data_req(info.request_id) {
                            send_event(cpu, SGI_IPI_ID as usize, IPI_EVENT_VIRTIO_PCI_DONE);
                        }
                        HyperCallResult::Ok(0)
                    }
                    VirtioPCIHypercallOp::Reset => {
                        drop(bridge);
                        VIRTIO_PCI_BRIDGE.lock().write_hypercall_info(
                            crate::device::virtio_trampoline::VirtioPCIHypercallInfo::new(),
                        );
                        HyperCallResult::Ok(0)
                    }
                }
            }
            _ => hv_result_err!(
                EINVAL,
                format!("Unknown virtio pci hypercall mode {}", arg0)
            ),
        }
    }
}
