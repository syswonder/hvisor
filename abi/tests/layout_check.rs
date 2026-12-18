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

use core::mem::{offset_of, size_of};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use hvisor_abi::virtio::backend::{
    self, VirtioBackendHeader, VirtioBackendMsg, VirtioBackendTarget,
};
use hvisor_abi::virtio::{spec, VirtqAvail, VirtqDesc, VirtqUsed, VirtqUsedElem};
use hvisor_abi::*;

#[test]
fn hypercall_roundtrip() {
    let cases = [
        (0u64, HyperCallCode::HvVirtioInit),
        (1, HyperCallCode::HvVirtioInjectIrq),
        (2, HyperCallCode::HvZoneStart),
        (3, HyperCallCode::HvZoneShutdown),
        (4, HyperCallCode::HvZoneList),
        (5, HyperCallCode::HvIvcInfo),
        (6, HyperCallCode::HvConfigCheck),
        (7, HyperCallCode::HvVirtioPCI),
        (8, HyperCallCode::HvZoneSetBootMode),
        (9, HyperCallCode::HvGetEcamBase),
        (11, HyperCallCode::HvClearInjectIrq),
        (86, HyperCallCode::HvVirtioGetIrq),
    ];
    for (num, code) in cases {
        assert_eq!(code as u64, num);
        assert_eq!(HyperCallCode::try_from(num), Ok(code));
    }
    assert_eq!(HyperCallCode::try_from(10), Err(10));
    assert_eq!(HyperCallCode::try_from(999), Err(999));
}

#[test]
fn fixed_invariants() {
    assert_eq!(CONFIG_MAGIC_VERSION, 0x7);
    assert_eq!(CONFIG_MAX_ZONES, 32);
    assert_eq!(CONFIG_MAX_MEMORY_REGIONS, 64);
    assert_eq!(CONFIG_MAX_INTERRUPTS, 1024);
    assert_eq!(CONFIG_MAX_PCI_DEV, 32);
    assert_eq!(size_of::<VpciDevType>(), 4);
    assert_eq!(size_of::<IvcInfo>(), 56);
    assert_eq!(size_of::<HvIvcControlTable>(), 24);
    assert!(size_of::<HvVirtioBridge>() <= 4096);
}

#[test]
fn virtio_abi_layouts() {
    assert_eq!(size_of::<VirtqDesc>(), 16);
    assert_eq!(size_of::<VirtqUsedElem>(), 8);
    assert_eq!(size_of::<VirtqAvail>(), 4);
    assert_eq!(size_of::<VirtqUsed>(), 4);
    assert_eq!(spec::device_id::BLOCK, 2);
    assert_eq!(spec::feature::VERSION_1, 32);
    assert_eq!(spec::status::DRIVER_OK, 4);
    assert_eq!(spec::VIRTIO_VENDOR_ID, 0x4856_4953);
}

#[test]
fn backend_protocol_layout() {
    assert_eq!(size_of::<VirtioBackendHeader>(), 40);
    assert_eq!(offset_of!(VirtioBackendHeader, sequence), 8);
    assert_eq!(offset_of!(VirtioBackendHeader, target), 12);
    assert_eq!(offset_of!(VirtioBackendHeader, queue_index), 28);
    assert_eq!(offset_of!(VirtioBackendHeader, queue_epoch), 32);
    assert_eq!(size_of::<VirtioBackendTarget>(), 16);
    assert_eq!(size_of::<backend::VirtioBackendConfigAccess>(), 20);
    assert_eq!(size_of::<backend::VirtioBackendConfigChanged>(), 4);
    assert_eq!(size_of::<backend::VirtioBackendDeviceDescriptor>(), 96);
    assert_eq!(size_of::<backend::VirtioBackendQueueConfig>(), 32);
    assert_eq!(size_of::<backend::VirtioBackendPayload>(), 96);
    assert_eq!(size_of::<backend::VirtioBackendMsg>(), 136);
    assert_eq!(offset_of!(VirtioBackendMsg, payload), 40);
    assert_eq!(backend::VIRTIO_BACKEND_MESSAGE_SIZE, 136);
    assert_eq!(backend::VIRTIO_BACKEND_ABI_VERSION, 1);
    assert_eq!(backend::op::GET_DESCRIPTOR, 1);
    assert_eq!(backend::op::COMPLETION, 0x1003);
}

#[test]
fn rust_and_c_layouts_match() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let include_dir = manifest_dir.join("include");
    let probe_src = manifest_dir.join("tests/c_layout_probe.c");
    let probe_bin =
        std::env::temp_dir().join(format!("hvisor_abi_layout_probe_{}", std::process::id()));

    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_string());
    let status = Command::new(&cc)
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(&include_dir)
        .arg(&probe_src)
        .arg("-o")
        .arg(&probe_bin)
        .status()
        .expect("failed to invoke C compiler");
    assert!(status.success(), "c_layout_probe.c failed to compile");

    let output = Command::new(&probe_bin)
        .output()
        .expect("failed to execute c_layout_probe");
    let _ = std::fs::remove_file(&probe_bin);
    assert!(output.status.success(), "c_layout_probe exited with error");

    let mut c_map = BTreeMap::new();
    for line in String::from_utf8(output.stdout).unwrap().lines() {
        let (k, v) = line.split_once('=').expect("malformed probe line");
        c_map.insert(k.to_string(), v.parse::<usize>().unwrap());
    }

    let expected: &[(&str, usize)] = &[
        (
            "size:HvConfigMemoryRegion",
            size_of::<HvConfigMemoryRegion>(),
        ),
        (
            "off:HvConfigMemoryRegion.mem_type",
            offset_of!(HvConfigMemoryRegion, mem_type),
        ),
        (
            "off:HvConfigMemoryRegion.physical_start",
            offset_of!(HvConfigMemoryRegion, physical_start),
        ),
        (
            "off:HvConfigMemoryRegion.virtual_start",
            offset_of!(HvConfigMemoryRegion, virtual_start),
        ),
        (
            "off:HvConfigMemoryRegion.size",
            offset_of!(HvConfigMemoryRegion, size),
        ),
        ("size:VpciDevType", size_of::<VpciDevType>()),
        ("size:HvPciDevConfig", size_of::<HvPciDevConfig>()),
        (
            "off:HvPciDevConfig.v_function",
            offset_of!(HvPciDevConfig, v_function),
        ),
        (
            "off:HvPciDevConfig.dev_type",
            offset_of!(HvPciDevConfig, dev_type),
        ),
        ("size:HvPciConfig", size_of::<HvPciConfig>()),
        (
            "off:HvPciConfig.bus_range_begin",
            offset_of!(HvPciConfig, bus_range_begin),
        ),
        ("off:HvPciConfig.domain", offset_of!(HvPciConfig, domain)),
        ("size:HvIvcConfig", size_of::<HvIvcConfig>()),
        (
            "off:HvIvcConfig.control_table_ipa",
            offset_of!(HvIvcConfig, control_table_ipa),
        ),
        (
            "off:HvIvcConfig.max_peers",
            offset_of!(HvIvcConfig, max_peers),
        ),
        ("size:HvZoneBootMode", size_of::<HvZoneBootMode>()),
        (
            "off:HvZoneBootMode.multiboot_info_paddr",
            offset_of!(HvZoneBootMode, multiboot_info_paddr),
        ),
        ("size:ZoneInfo", size_of::<ZoneInfo>()),
        ("off:ZoneInfo.cpus", offset_of!(ZoneInfo, cpus)),
        ("off:ZoneInfo.name", offset_of!(ZoneInfo, name)),
        ("off:ZoneInfo.is_err", offset_of!(ZoneInfo, is_err)),
        ("size:Gicv2Config", size_of::<Gicv2Config>()),
        ("size:Gicv3Config", size_of::<Gicv3Config>()),
        ("size:GicConfig", size_of::<GicConfig>()),
        // repr(C, u64) enum places the 8-byte discriminant at offset 0 and payload at offset 8
        ("off:GicConfig.tag", 0),
        ("off:GicConfig.gicv2", 8),
        ("off:GicConfig.gicv3", 8),
        ("size:Uefi", size_of::<Uefi>()),
        ("size:UefiConfig", size_of::<UefiConfig>()),
        ("off:UefiConfig.tag", 0),
        ("off:UefiConfig.uefi", 8),
        ("size:Aarch64ArchConfig", size_of::<Aarch64ArchConfig>()),
        (
            "off:Aarch64ArchConfig.gic_config",
            offset_of!(Aarch64ArchConfig, gic_config),
        ),
        (
            "off:Aarch64ArchConfig.uefi_config",
            offset_of!(Aarch64ArchConfig, uefi_config),
        ),
        ("size:Riscv64ArchConfig", size_of::<Riscv64ArchConfig>()),
        (
            "size:Loongarch64ArchConfig",
            size_of::<Loongarch64ArchConfig>(),
        ),
        ("size:X86_64ArchConfig", size_of::<X86_64ArchConfig>()),
        (
            "off:X86_64ArchConfig.screen_base",
            offset_of!(X86_64ArchConfig, screen_base),
        ),
        ("size:Aarch64ZoneConfig", size_of::<Aarch64ZoneConfig>()),
        (
            "off:Aarch64ZoneConfig.cpus",
            offset_of!(Aarch64ZoneConfig, cpus),
        ),
        (
            "off:Aarch64ZoneConfig.memory_regions",
            offset_of!(Aarch64ZoneConfig, memory_regions),
        ),
        (
            "off:Aarch64ZoneConfig.interrupts_bitmap",
            offset_of!(Aarch64ZoneConfig, interrupts_bitmap),
        ),
        (
            "off:Aarch64ZoneConfig.ivc_configs",
            offset_of!(Aarch64ZoneConfig, ivc_configs),
        ),
        (
            "off:Aarch64ZoneConfig.entry_point",
            offset_of!(Aarch64ZoneConfig, entry_point),
        ),
        (
            "off:Aarch64ZoneConfig.arch_config",
            offset_of!(Aarch64ZoneConfig, arch_config),
        ),
        (
            "off:Aarch64ZoneConfig.num_pci_bus",
            offset_of!(Aarch64ZoneConfig, num_pci_bus),
        ),
        (
            "off:Aarch64ZoneConfig.alloc_pci_devs",
            offset_of!(Aarch64ZoneConfig, alloc_pci_devs),
        ),
        ("size:Riscv64ZoneConfig", size_of::<Riscv64ZoneConfig>()),
        (
            "off:Riscv64ZoneConfig.arch_config",
            offset_of!(Riscv64ZoneConfig, arch_config),
        ),
        (
            "off:Riscv64ZoneConfig.alloc_pci_devs",
            offset_of!(Riscv64ZoneConfig, alloc_pci_devs),
        ),
        (
            "size:Loongarch64ZoneConfig",
            size_of::<Loongarch64ZoneConfig>(),
        ),
        (
            "off:Loongarch64ZoneConfig.arch_config",
            offset_of!(Loongarch64ZoneConfig, arch_config),
        ),
        (
            "off:Loongarch64ZoneConfig.alloc_pci_devs",
            offset_of!(Loongarch64ZoneConfig, alloc_pci_devs),
        ),
        ("size:X86_64ZoneConfig", size_of::<X86_64ZoneConfig>()),
        (
            "off:X86_64ZoneConfig.arch_config",
            offset_of!(X86_64ZoneConfig, arch_config),
        ),
        (
            "off:X86_64ZoneConfig.alloc_pci_devs",
            offset_of!(X86_64ZoneConfig, alloc_pci_devs),
        ),
        ("size:HvisorDeviceReq", size_of::<HvisorDeviceReq>()),
        (
            "off:HvisorDeviceReq.src_zone",
            offset_of!(HvisorDeviceReq, src_zone),
        ),
        (
            "off:HvisorDeviceReq.padding",
            offset_of!(HvisorDeviceReq, padding),
        ),
        ("size:HvisorDeviceRes", size_of::<HvisorDeviceRes>()),
        ("size:HvVirtioBridge", size_of::<HvVirtioBridge>()),
        (
            "off:HvVirtioBridge.req_list",
            offset_of!(HvVirtioBridge, req_list),
        ),
        (
            "off:HvVirtioBridge.res_list",
            offset_of!(HvVirtioBridge, res_list),
        ),
        (
            "off:HvVirtioBridge.cfg_flags",
            offset_of!(HvVirtioBridge, cfg_flags),
        ),
        (
            "off:HvVirtioBridge.cfg_values",
            offset_of!(HvVirtioBridge, cfg_values),
        ),
        (
            "off:HvVirtioBridge.mmio_addrs",
            offset_of!(HvVirtioBridge, mmio_addrs),
        ),
        (
            "off:HvVirtioBridge.need_wakeup",
            offset_of!(HvVirtioBridge, need_wakeup),
        ),
        ("size:IvcInfo", size_of::<IvcInfo>()),
        ("off:IvcInfo.ivc_ct_ipas", offset_of!(IvcInfo, ivc_ct_ipas)),
        ("off:IvcInfo.ivc_ids", offset_of!(IvcInfo, ivc_ids)),
        ("off:IvcInfo.ivc_irqs", offset_of!(IvcInfo, ivc_irqs)),
        ("size:HvIvcControlTable", size_of::<HvIvcControlTable>()),
        (
            "off:HvIvcControlTable.ipi_invoke",
            offset_of!(HvIvcControlTable, ipi_invoke),
        ),
        ("size:HvIvcUserInfo", size_of::<HvIvcUserInfo>()),
        ("size:HvIrqLineArgs", size_of::<HvIrqLineArgs>()),
        ("size:HvLoadImageArgs", size_of::<HvLoadImageArgs>()),
        ("size:HvZoneListArgs", size_of::<HvZoneListArgs>()),
        (
            "off:HvZoneListArgs.zones",
            offset_of!(HvZoneListArgs, zones),
        ),
        ("size:HvScmiClockAttr", size_of::<HvScmiClockAttr>()),
        (
            "size:HvScmiClockRatesInfo",
            size_of::<HvScmiClockRatesInfo>(),
        ),
        ("size:HvScmiClockRateInfo", size_of::<HvScmiClockRateInfo>()),
        (
            "size:HvScmiClockRateSetInfo",
            size_of::<HvScmiClockRateSetInfo>(),
        ),
        (
            "size:HvScmiClockConfigInfo",
            size_of::<HvScmiClockConfigInfo>(),
        ),
        ("size:HvScmiClockNameInfo", size_of::<HvScmiClockNameInfo>()),
        ("size:HvScmiClockArgs", size_of::<HvScmiClockArgs>()),
        (
            "off:HvScmiClockArgs.zone_id",
            offset_of!(HvScmiClockArgs, zone_id),
        ),
        ("off:HvScmiClockArgs.u", offset_of!(HvScmiClockArgs, u)),
        ("size:HvScmiResetArgs", size_of::<HvScmiResetArgs>()),
        ("off:HvScmiResetArgs.u", offset_of!(HvScmiResetArgs, u)),
        ("size:HvScmiPowerAttr", size_of::<HvScmiPowerAttr>()),
        (
            "size:HvScmiPowerStateInfo",
            size_of::<HvScmiPowerStateInfo>(),
        ),
        ("size:HvScmiPowerArgs", size_of::<HvScmiPowerArgs>()),
        (
            "off:HvScmiPowerArgs.zone_id",
            offset_of!(HvScmiPowerArgs, zone_id),
        ),
        ("off:HvScmiPowerArgs.u", offset_of!(HvScmiPowerArgs, u)),
    ];

    assert_eq!(
        c_map.len(),
        expected.len(),
        "mismatch between C probe entries and Rust assertions"
    );
    for &(key, rust_val) in expected {
        let c_val = *c_map
            .get(key)
            .unwrap_or_else(|| panic!("missing key in C probe: {}", key));
        assert_eq!(
            c_val, rust_val,
            "ABI layout mismatch for {}: C={} vs Rust={}",
            key, c_val, rust_val
        );
    }
}
