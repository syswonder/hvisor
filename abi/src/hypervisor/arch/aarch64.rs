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

use crate::hypervisor::config::{
    BitmapWord, HvConfigMemoryRegion, HvIvcConfig, HvPciConfig, HvPciDevConfig,
    CONFIG_INTERRUPTS_BITMAP_WORDS, CONFIG_MAX_IVC_CONFIGS, CONFIG_MAX_MEMORY_REGIONS,
    CONFIG_MAX_PCI_DEV, CONFIG_NAME_MAXLEN, CONFIG_PCI_BUS_MAXNUM,
};

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Uefi {
    pub memory_map_addr: u64,
    pub memory_map_size: u64,
    pub sys_map_addr: u64,
}

#[repr(C, u64)]
#[derive(Debug, Clone, Copy)]
pub enum UefiConfig {
    Uefi(Uefi) = 0,
    NoUefi = 1,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Gicv2Config {
    pub gicd_base: u64,
    pub gicd_size: u64,
    pub gicc_base: u64,
    pub gicc_size: u64,
    pub gicc_offset: u64,
    pub gich_base: u64,
    pub gich_size: u64,
    pub gicv_base: u64,
    pub gicv_size: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Gicv3Config {
    pub gicd_base: u64,
    pub gicd_size: u64,
    pub gicr_base: u64,
    pub gicr_size: u64,
    pub gits_base: u64,
    pub gits_size: u64,
}

#[repr(C, u64)]
#[derive(Debug, Clone, Copy)]
pub enum GicConfig {
    Gicv2(Gicv2Config) = 0,
    Gicv3(Gicv3Config) = 1,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Aarch64ArchConfig {
    pub is_aarch32: u8,
    pub gic_config: GicConfig,
    pub uefi_config: UefiConfig,
}

#[repr(C)]
#[derive(Debug, Clone)]
pub struct Aarch64ZoneConfig {
    pub zone_id: u32,
    pub cpus: u64,
    pub num_memory_regions: u32,
    pub memory_regions: [HvConfigMemoryRegion; CONFIG_MAX_MEMORY_REGIONS],
    pub interrupts_bitmap: [BitmapWord; CONFIG_INTERRUPTS_BITMAP_WORDS],
    pub num_ivc_configs: u32,
    pub ivc_configs: [HvIvcConfig; CONFIG_MAX_IVC_CONFIGS],
    pub entry_point: u64,
    pub kernel_load_paddr: u64,
    pub kernel_size: u64,
    pub dtb_load_paddr: u64,
    pub dtb_size: u64,
    pub name: [u8; CONFIG_NAME_MAXLEN],
    pub arch_config: Aarch64ArchConfig,
    pub num_pci_bus: u64,
    pub pci_config: [HvPciConfig; CONFIG_PCI_BUS_MAXNUM],
    pub num_pci_devs: u64,
    pub alloc_pci_devs: [HvPciDevConfig; CONFIG_MAX_PCI_DEV],
}
