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

//! Zone JSON parsing and management commands (`zone start`, `zone shutdown`, `zone list`).

use hvisor_abi::{
    BitmapWord, HvConfigMemoryRegion, HvIvcConfig, HvPciConfig, HvPciDevConfig, VpciDevType,
    CONFIG_INTERRUPTS_BITMAP_BITS_PER_WORD, CONFIG_INTERRUPTS_BITMAP_WORDS, CONFIG_MAX_INTERRUPTS,
    CONFIG_MAX_IVC_CONFIGS, CONFIG_MAX_MEMORY_REGIONS, CONFIG_MAX_PCI_DEV, CONFIG_NAME_MAXLEN,
    CONFIG_PCI_BUS_MAXNUM, MEM_TYPE_IO, MEM_TYPE_RAM, MEM_TYPE_VIRTIO,
};

use crate::json::JsonValue;

#[allow(dead_code)]
pub struct CommonZoneFields {
    pub zone_id: u32,
    pub cpus: u64,
    pub num_memory_regions: u32,
    pub memory_regions: [HvConfigMemoryRegion; CONFIG_MAX_MEMORY_REGIONS],
    pub interrupts_bitmap: [BitmapWord; CONFIG_INTERRUPTS_BITMAP_WORDS],
    pub num_ivc_configs: u32,
    pub ivc_configs: [HvIvcConfig; CONFIG_MAX_IVC_CONFIGS],
    pub entry_point: u64,
    pub kernel_load_paddr: u64,
    pub dtb_load_paddr: u64,
    pub kernel_filepath: String,
    pub dtb_filepath: Option<String>,
    pub name: [u8; CONFIG_NAME_MAXLEN],
    pub num_pci_bus: u64,
    pub pci_config: [HvPciConfig; CONFIG_PCI_BUS_MAXNUM],
    pub num_pci_devs: u64,
    pub alloc_pci_devs: [HvPciDevConfig; CONFIG_MAX_PCI_DEV],
}

pub fn parse_common_zone_fields(root: &JsonValue) -> Result<CommonZoneFields, String> {
    let zone_id = root.req("zone_id")?.as_u32()?;
    let name_str = root.req("name")?.as_str()?;
    if name_str.len() >= CONFIG_NAME_MAXLEN {
        return Err(format!(
            "zone name `{name_str}` exceeds {CONFIG_NAME_MAXLEN} bytes"
        ));
    }
    let mut name = [0u8; CONFIG_NAME_MAXLEN];
    name[..name_str.len()].copy_from_slice(name_str.as_bytes());

    let mut cpus: u64 = 0;
    for c in root.req("cpus")?.as_array()? {
        let bit = c.as_u32()?;
        if bit >= 64 {
            return Err(format!("cpu id {bit} out of range"));
        }
        cpus |= 1u64 << bit;
    }

    let regions_arr = root.req("memory_regions")?.as_array()?;
    if regions_arr.len() > CONFIG_MAX_MEMORY_REGIONS {
        return Err("too many memory_regions".into());
    }
    let mut memory_regions = [HvConfigMemoryRegion::default(); CONFIG_MAX_MEMORY_REGIONS];
    for (i, item) in regions_arr.iter().enumerate() {
        let ty = match item.req("type")?.as_str()? {
            "ram" => MEM_TYPE_RAM,
            "io" => MEM_TYPE_IO,
            "virtio" => MEM_TYPE_VIRTIO,
            other => return Err(format!("unknown memory region type `{other}`")),
        };
        memory_regions[i] = HvConfigMemoryRegion {
            mem_type: ty,
            physical_start: item.req("physical_start")?.as_u64()?,
            virtual_start: item.req("virtual_start")?.as_u64()?,
            size: item.req("size")?.as_u64()?,
        };
    }

    let mut interrupts_bitmap = [0 as BitmapWord; CONFIG_INTERRUPTS_BITMAP_WORDS];
    if let Some(irqs) = root.get("interrupts") {
        for irq in irqs.as_array()? {
            let id = irq.as_u32()? as usize;
            if id >= CONFIG_MAX_INTERRUPTS {
                return Err(format!("interrupt {id} exceeds {CONFIG_MAX_INTERRUPTS}"));
            }
            interrupts_bitmap[id / CONFIG_INTERRUPTS_BITMAP_BITS_PER_WORD] |=
                1u32 << (id % CONFIG_INTERRUPTS_BITMAP_BITS_PER_WORD);
        }
    }

    let mut ivc_configs = [HvIvcConfig::default(); CONFIG_MAX_IVC_CONFIGS];
    let mut num_ivc_configs = 0u32;
    if let Some(ivcs) = root.get("ivc_configs") {
        let arr = ivcs.as_array()?;
        if arr.len() > CONFIG_MAX_IVC_CONFIGS {
            return Err("too many ivc_configs".into());
        }
        num_ivc_configs = arr.len() as u32;
        for (i, item) in arr.iter().enumerate() {
            ivc_configs[i] = HvIvcConfig {
                ivc_id: item.req("ivc_id")?.as_u32()?,
                peer_id: item.req("peer_id")?.as_u32()?,
                control_table_ipa: item.req("control_table_ipa")?.as_u64()?,
                shared_mem_ipa: item.req("shared_mem_ipa")?.as_u64()?,
                rw_sec_size: item.req("rw_sec_size")?.as_u32()?,
                out_sec_size: item.req("out_sec_size")?.as_u32()?,
                interrupt_num: item.req("interrupt_num")?.as_u32()?,
                max_peers: item.req("max_peers")?.as_u32()?,
            };
        }
    }

    let mut pci_config = [HvPciConfig::new_empty(); CONFIG_PCI_BUS_MAXNUM];
    let mut num_pci_bus = 0u64;
    if let Some(pcis) = root.get("pci_config") {
        let arr = pcis.as_array()?;
        if arr.len() > CONFIG_PCI_BUS_MAXNUM {
            return Err("too many pci_config entries".into());
        }
        num_pci_bus = arr.len() as u64;
        for (i, item) in arr.iter().enumerate() {
            pci_config[i] = HvPciConfig {
                ecam_base: item.req("ecam_base")?.as_u64()?,
                ecam_size: item.req("ecam_size")?.as_u64()?,
                io_base: item.req("io_base")?.as_u64()?,
                io_size: item.req("io_size")?.as_u64()?,
                pci_io_base: item.req("pci_io_base")?.as_u64()?,
                mem32_base: item.req("mem32_base")?.as_u64()?,
                mem32_size: item.req("mem32_size")?.as_u64()?,
                pci_mem32_base: item.req("pci_mem32_base")?.as_u64()?,
                mem64_base: item.req("mem64_base")?.as_u64()?,
                mem64_size: item.req("mem64_size")?.as_u64()?,
                pci_mem64_base: item.req("pci_mem64_base")?.as_u64()?,
                bus_range_begin: item.req("bus_range_begin")?.as_u32()?,
                bus_range_end: item.req("bus_range_end")?.as_u32()?,
                domain: item.req("domain")?.as_u8()?,
            };
        }
    }

    let mut alloc_pci_devs = [HvPciDevConfig::default(); CONFIG_MAX_PCI_DEV];
    let mut num_pci_devs = 0u64;
    if let Some(devs) = root.get("alloc_pci_devs") {
        let arr = devs.as_array()?;
        if arr.len() > CONFIG_MAX_PCI_DEV {
            return Err("too many alloc_pci_devs".into());
        }
        num_pci_devs = arr.len() as u64;
        for (i, item) in arr.iter().enumerate() {
            let dev_type = match item
                .get("dev_type")
                .map(|v| v.as_u32())
                .transpose()?
                .unwrap_or(0)
            {
                0 => VpciDevType::Physical,
                1 => VpciDevType::StandardVdev,
                2 => VpciDevType::VirtioRng,
                3 => VpciDevType::VirtioBlk,
                other => return Err(format!("unsupported dev_type {other}")),
            };
            alloc_pci_devs[i] = HvPciDevConfig {
                domain: item.req("domain")?.as_u8()?,
                bus: item.req("bus")?.as_u8()?,
                device: item.req("device")?.as_u8()?,
                function: item.req("function")?.as_u8()?,
                v_bus: item.req("v_bus")?.as_u8()?,
                v_device: item.req("v_device")?.as_u8()?,
                v_function: item.req("v_function")?.as_u8()?,
                dev_type,
            };
        }
    }

    let entry_point = root.req("entry_point")?.as_u64()?;
    let kernel_load_paddr = root.req("kernel_load_paddr")?.as_u64()?;
    let dtb_load_paddr = root
        .get("dtb_load_paddr")
        .map(|v| v.as_u64())
        .transpose()?
        .unwrap_or(0);
    let kernel_filepath = root.req("kernel_filepath")?.as_str()?.to_string();
    let dtb_filepath = root
        .get("dtb_filepath")
        .and_then(|v| v.as_str().ok())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    Ok(CommonZoneFields {
        zone_id,
        cpus,
        num_memory_regions: regions_arr.len() as u32,
        memory_regions,
        interrupts_bitmap,
        num_ivc_configs,
        ivc_configs,
        entry_point,
        kernel_load_paddr,
        dtb_load_paddr,
        kernel_filepath,
        dtb_filepath,
        name,
        num_pci_bus,
        pci_config,
        num_pci_devs,
        alloc_pci_devs,
    })
}

#[allow(dead_code)]
pub fn parse_aarch64_arch(root: &JsonValue) -> Result<hvisor_abi::Aarch64ArchConfig, String> {
    let arch = root.req("arch_config")?;
    let gic_config = match arch.req("gic_version")?.as_str()? {
        "v2" => hvisor_abi::GicConfig::Gicv2(hvisor_abi::Gicv2Config {
            gicd_base: arch.req("gicd_base")?.as_u64()?,
            gicd_size: arch.req("gicd_size")?.as_u64()?,
            gicc_base: arch.req("gicc_base")?.as_u64()?,
            gicc_size: arch.req("gicc_size")?.as_u64()?,
            gicc_offset: arch.req("gicc_offset")?.as_u64()?,
            gich_base: arch.req("gich_base")?.as_u64()?,
            gich_size: arch.req("gich_size")?.as_u64()?,
            gicv_base: arch.req("gicv_base")?.as_u64()?,
            gicv_size: arch.req("gicv_size")?.as_u64()?,
        }),
        "v3" => hvisor_abi::GicConfig::Gicv3(hvisor_abi::Gicv3Config {
            gicd_base: arch.req("gicd_base")?.as_u64()?,
            gicd_size: arch.req("gicd_size")?.as_u64()?,
            gicr_base: arch.req("gicr_base")?.as_u64()?,
            gicr_size: arch.req("gicr_size")?.as_u64()?,
            gits_base: arch
                .get("gits_base")
                .map(|v| v.as_u64())
                .transpose()?
                .unwrap_or(0),
            gits_size: arch
                .get("gits_size")
                .map(|v| v.as_u64())
                .transpose()?
                .unwrap_or(0),
        }),
        other => return Err(format!("invalid gic_version `{other}`")),
    };
    let is_aarch32 = arch
        .get("is_aarch32")
        .map(|v| v.as_bool())
        .transpose()?
        .unwrap_or(false) as u8;
    let uefi_config = if let Some(addr) = arch.get("memory_map_addr") {
        hvisor_abi::UefiConfig::Uefi(hvisor_abi::Uefi {
            memory_map_addr: addr.as_u64()?,
            memory_map_size: arch.req("memory_map_size")?.as_u64()?,
            sys_map_addr: arch.req("sys_map_addr")?.as_u64()?,
        })
    } else {
        hvisor_abi::UefiConfig::NoUefi
    };
    Ok(hvisor_abi::Aarch64ArchConfig {
        is_aarch32,
        gic_config,
        uefi_config,
    })
}

#[allow(dead_code)]
pub fn parse_riscv64_arch(root: &JsonValue) -> Result<hvisor_abi::Riscv64ArchConfig, String> {
    let arch = root.req("arch_config")?;
    Ok(hvisor_abi::Riscv64ArchConfig {
        plic_base: arch
            .get("plic_base")
            .map(|v| v.as_u64())
            .transpose()?
            .unwrap_or(0),
        plic_size: arch
            .get("plic_size")
            .map(|v| v.as_u64())
            .transpose()?
            .unwrap_or(0),
        aplic_base: arch
            .get("aplic_base")
            .map(|v| v.as_u64())
            .transpose()?
            .unwrap_or(0),
        aplic_size: arch
            .get("aplic_size")
            .map(|v| v.as_u64())
            .transpose()?
            .unwrap_or(0),
    })
}

#[cfg(target_os = "linux")]
pub mod cmd {
    use super::*;
    use crate::daemon::control_client;
    use crate::json;
    use crate::sys::linux::HvisorDev;
    use hvisor_abi::{ZoneInfo, CONFIG_MAGIC_VERSION, CONFIG_MAX_ZONES};
    use std::fs;

    pub fn zone_start(json_path: &str) -> Result<(), String> {
        let text = fs::read_to_string(json_path).map_err(|e| format!("read `{json_path}`: {e}"))?;
        let root = json::parse(&text)?;
        let common = parse_common_zone_fields(&root)?;

        let dev = HvisorDev::open().map_err(|e| format!("open /dev/hvisor: {e}"))?;
        let hv_ver = dev
            .config_check()
            .map_err(|e| format!("config_check: {e}"))?;
        if hv_ver as usize != CONFIG_MAGIC_VERSION {
            return Err(format!(
                "ABI version mismatch: hypervisor={hv_ver}, tool={CONFIG_MAGIC_VERSION}"
            ));
        }

        let kernel_bytes = fs::read(&common.kernel_filepath)
            .map_err(|e| format!("read kernel `{}`: {e}", common.kernel_filepath))?;
        dev.load_image(&kernel_bytes, common.kernel_load_paddr)
            .map_err(|e| format!("load kernel image: {e}"))?;
        let kernel_size = kernel_bytes.len() as u64;

        let dtb_size = if let Some(ref dtb_path) = common.dtb_filepath {
            let dtb_bytes =
                fs::read(dtb_path).map_err(|e| format!("read dtb `{dtb_path}`: {e}"))?;
            dev.load_image(&dtb_bytes, common.dtb_load_paddr)
                .map_err(|e| format!("load dtb image: {e}"))?;
            dtb_bytes.len() as u64
        } else {
            0
        };

        #[cfg(target_arch = "aarch64")]
        {
            let arch_cfg = parse_aarch64_arch(&root)?;
            let cfg = hvisor_abi::Aarch64ZoneConfig::new(
                common.zone_id,
                common.cpus,
                common.num_memory_regions,
                common.memory_regions,
                common.interrupts_bitmap,
                common.num_ivc_configs,
                common.ivc_configs,
                common.entry_point,
                common.kernel_load_paddr,
                kernel_size,
                common.dtb_load_paddr,
                dtb_size,
                common.name,
                arch_cfg,
                common.num_pci_bus,
                common.pci_config,
                common.num_pci_devs,
                common.alloc_pci_devs,
            );
            dev.zone_start(&cfg)
                .map_err(|e| format!("zone_start: {e}"))?;
        }
        #[cfg(target_arch = "riscv64")]
        {
            let arch_cfg = parse_riscv64_arch(&root)?;
            let cfg = hvisor_abi::Riscv64ZoneConfig::new(
                common.zone_id,
                common.cpus,
                common.num_memory_regions,
                common.memory_regions,
                common.interrupts_bitmap,
                common.num_ivc_configs,
                common.ivc_configs,
                common.entry_point,
                common.kernel_load_paddr,
                kernel_size,
                common.dtb_load_paddr,
                dtb_size,
                common.name,
                arch_cfg,
                common.num_pci_bus,
                common.pci_config,
                common.num_pci_devs,
                common.alloc_pci_devs,
            );
            dev.zone_start(&cfg)
                .map_err(|e| format!("zone_start: {e}"))?;
        }
        #[cfg(target_arch = "loongarch64")]
        {
            let arch_cfg = hvisor_abi::Loongarch64ArchConfig { dummy: 0 };
            let cfg = hvisor_abi::Loongarch64ZoneConfig::new(
                common.zone_id,
                common.cpus,
                common.num_memory_regions,
                common.memory_regions,
                common.interrupts_bitmap,
                common.num_ivc_configs,
                common.ivc_configs,
                common.entry_point,
                common.kernel_load_paddr,
                kernel_size,
                common.dtb_load_paddr,
                dtb_size,
                common.name,
                arch_cfg,
                common.num_pci_bus,
                common.pci_config,
                common.num_pci_devs,
                common.alloc_pci_devs,
            );
            dev.zone_start(&cfg)
                .map_err(|e| format!("zone_start: {e}"))?;
        }
        #[cfg(target_arch = "x86_64")]
        {
            let arch = root.req("arch_config")?;
            let arch_cfg = hvisor_abi::X86_64ArchConfig {
                ioapic_base: arch.req("ioapic_base")?.as_u64()?,
                ioapic_size: arch.req("ioapic_size")?.as_u64()?,
                kernel_entry_gpa: arch
                    .get("kernel_entry_gpa")
                    .map(|v| v.as_u64())
                    .transpose()?
                    .unwrap_or(0),
                cmdline_load_gpa: arch
                    .get("cmdline_load_gpa")
                    .map(|v| v.as_u64())
                    .transpose()?
                    .unwrap_or(0),
                setup_load_gpa: arch
                    .get("setup_load_gpa")
                    .map(|v| v.as_u64())
                    .transpose()?
                    .unwrap_or(0),
                initrd_load_gpa: arch
                    .get("initrd_load_gpa")
                    .map(|v| v.as_u64())
                    .transpose()?
                    .unwrap_or(0),
                initrd_size: 0,
                rsdp_memory_region_id: arch
                    .get("rsdp_memory_region_id")
                    .map(|v| v.as_u64())
                    .transpose()?
                    .unwrap_or(0),
                acpi_memory_region_id: arch
                    .get("acpi_memory_region_id")
                    .map(|v| v.as_u64())
                    .transpose()?
                    .unwrap_or(0),
                uefi_memory_region_id: arch
                    .get("uefi_memory_region_id")
                    .map(|v| v.as_u64())
                    .transpose()?
                    .unwrap_or(0),
                screen_base: arch
                    .get("screen_base")
                    .map(|v| v.as_u64())
                    .transpose()?
                    .unwrap_or(0),
            };
            let cfg = hvisor_abi::X86_64ZoneConfig::new(
                common.zone_id,
                common.cpus,
                common.num_memory_regions,
                common.memory_regions,
                common.interrupts_bitmap,
                common.num_ivc_configs,
                common.ivc_configs,
                common.entry_point,
                common.kernel_load_paddr,
                kernel_size,
                common.dtb_load_paddr,
                dtb_size,
                common.name,
                arch_cfg,
                common.num_pci_bus,
                common.pci_config,
                common.num_pci_devs,
                common.alloc_pci_devs,
            );
            dev.zone_start(&cfg)
                .map_err(|e| format!("zone_start: {e}"))?;
        }
        Ok(())
    }

    pub fn zone_shutdown(zone_id: u32, force: bool) -> Result<(), String> {
        if zone_id == 0 || (zone_id as usize) >= CONFIG_MAX_ZONES {
            return Err(format!("invalid zone_id {zone_id}"));
        }
        if !force {
            control_client("cleanup-zone", &zone_id.to_string(), true)?;
        }
        let dev = HvisorDev::open().map_err(|e| format!("open /dev/hvisor: {e}"))?;
        dev.zone_shutdown(zone_id as u64)
            .map_err(|e| format!("zone_shutdown: {e}"))
    }

    pub fn zone_list() -> Result<(), String> {
        let dev = HvisorDev::open().map_err(|e| format!("open /dev/hvisor: {e}"))?;
        let mut zones = [ZoneInfo {
            zone_id: 0,
            cpus: 0,
            name: [0; CONFIG_NAME_MAXLEN],
            is_err: 0,
        }; CONFIG_MAX_ZONES];
        let cnt = dev
            .zone_list(&mut zones)
            .map_err(|e| format!("zone_list: {e}"))?;
        println!(
            "| {:>15} | {:>17} | {:>15} | {:>10} |",
            "zone_id", "cpus", "name", "status"
        );
        for z in &zones[..cnt] {
            let cpus: Vec<String> = (0..64u32)
                .filter(|b| (z.cpus >> b) & 1 != 0)
                .map(|b| b.to_string())
                .collect();
            let cpu_str = if cpus.is_empty() {
                "none".to_string()
            } else {
                cpus.join(", ")
            };
            let end = z.name.iter().position(|&b| b == 0).unwrap_or(z.name.len());
            let name = String::from_utf8_lossy(&z.name[..end]);
            let status = if z.is_err != 0 { "error" } else { "running" };
            println!(
                "| {:>15} | {:>17} | {:>15} | {:>10} |",
                z.zone_id, cpu_str, name, status
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json;

    #[test]
    fn parse_qemu_gicv3_zone1_config() {
        let raw = include_str!("../../../../platform/aarch64/qemu-gicv3/configs/zone1-linux.json");
        let root = json::parse(raw).unwrap();
        let common = parse_common_zone_fields(&root).unwrap();
        assert_eq!(common.zone_id, 1);
        assert_eq!(common.cpus, (1 << 2) | (1 << 3));
        assert_eq!(common.num_memory_regions, 4);
        assert_eq!(common.entry_point, 0x5040_0000);
        let arch = parse_aarch64_arch(&root).unwrap();
        assert!(matches!(arch.gic_config, hvisor_abi::GicConfig::Gicv3(_)));
        assert!(matches!(arch.uefi_config, hvisor_abi::UefiConfig::NoUefi));
    }
}
