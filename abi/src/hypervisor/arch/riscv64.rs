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
pub struct Riscv64ArchConfig {
    pub plic_base: u64,
    pub plic_size: u64,
    pub aplic_base: u64,
    pub aplic_size: u64,
}

#[repr(C)]
#[derive(Debug, Clone)]
pub struct Riscv64ZoneConfig {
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
    pub arch_config: Riscv64ArchConfig,
    pub num_pci_bus: u64,
    pub pci_config: [HvPciConfig; CONFIG_PCI_BUS_MAXNUM],
    pub num_pci_devs: u64,
    pub alloc_pci_devs: [HvPciDevConfig; CONFIG_MAX_PCI_DEV],
}
