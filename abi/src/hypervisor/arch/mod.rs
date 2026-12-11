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

pub mod aarch64;
pub mod loongarch64;
pub mod riscv64;
pub mod x86_64;

pub use aarch64::*;
pub use loongarch64::*;
pub use riscv64::*;
pub use x86_64::*;

use crate::hypervisor::config::{
    BitmapWord, HvConfigMemoryRegion, HvIvcConfig, HvPciConfig, HvPciDevConfig,
    CONFIG_INTERRUPTS_BITMAP_WORDS, CONFIG_MAX_IVC_CONFIGS, CONFIG_MAX_MEMORY_REGIONS,
    CONFIG_MAX_PCI_DEV, CONFIG_NAME_MAXLEN, CONFIG_PCI_BUS_MAXNUM,
};

macro_rules! impl_zone_config_methods {
    ($zone_ty:ident, $arch_ty:ident) => {
        impl $zone_ty {
            #[allow(clippy::too_many_arguments)]
            pub const fn new(
                zone_id: u32,
                cpus: u64,
                num_memory_regions: u32,
                memory_regions: [HvConfigMemoryRegion; CONFIG_MAX_MEMORY_REGIONS],
                interrupts_bitmap: [BitmapWord; CONFIG_INTERRUPTS_BITMAP_WORDS],
                num_ivc_configs: u32,
                ivc_configs: [HvIvcConfig; CONFIG_MAX_IVC_CONFIGS],
                entry_point: u64,
                kernel_load_paddr: u64,
                kernel_size: u64,
                dtb_load_paddr: u64,
                dtb_size: u64,
                name: [u8; CONFIG_NAME_MAXLEN],
                arch_config: $arch_ty,
                num_pci_bus: u64,
                pci_config: [HvPciConfig; CONFIG_PCI_BUS_MAXNUM],
                num_pci_devs: u64,
                alloc_pci_devs: [HvPciDevConfig; CONFIG_MAX_PCI_DEV],
            ) -> Self {
                Self {
                    zone_id,
                    cpus,
                    num_memory_regions,
                    memory_regions,
                    interrupts_bitmap,
                    num_ivc_configs,
                    ivc_configs,
                    entry_point,
                    kernel_load_paddr,
                    kernel_size,
                    dtb_load_paddr,
                    dtb_size,
                    name,
                    arch_config,
                    num_pci_bus,
                    pci_config,
                    num_pci_devs,
                    alloc_pci_devs,
                }
            }

            pub fn memory_regions(&self) -> &[HvConfigMemoryRegion] {
                &self.memory_regions[..self.num_memory_regions as usize]
            }

            pub fn interrupts_bitmap(&self) -> &[BitmapWord] {
                &self.interrupts_bitmap
            }

            pub fn ivc_config(&self) -> &[HvIvcConfig] {
                &self.ivc_configs[..self.num_ivc_configs as usize]
            }

            pub fn pci_config(&self) -> &[HvPciConfig] {
                &self.pci_config[..self.num_pci_bus as usize]
            }

            pub fn cpu_ids(&self) -> impl Iterator<Item = u64> + '_ {
                (0..64u64).filter(move |&i| (self.cpus >> i) & 1 == 1)
            }
        }
    };
}

impl_zone_config_methods!(Aarch64ZoneConfig, Aarch64ArchConfig);
impl_zone_config_methods!(Riscv64ZoneConfig, Riscv64ArchConfig);
impl_zone_config_methods!(Loongarch64ZoneConfig, Loongarch64ArchConfig);
impl_zone_config_methods!(X86_64ZoneConfig, X86_64ArchConfig);
