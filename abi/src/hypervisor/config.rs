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

pub const MEM_TYPE_RAM: u32 = 0;
pub const MEM_TYPE_IO: u32 = 1;
pub const MEM_TYPE_VIRTIO: u32 = 2;

/// Bump whenever `HvZoneConfig` or any arch-specific zone config layout changes.
pub const CONFIG_MAGIC_VERSION: usize = 0x7;
pub const CONFIG_MAX_MEMORY_REGIONS: usize = 64;

pub type BitmapWord = u32;
pub const CONFIG_MAX_INTERRUPTS: usize = 1024;
pub const CONFIG_INTERRUPTS_BITMAP_BITS_PER_WORD: usize = 32;
pub const CONFIG_INTERRUPTS_BITMAP_WORDS: usize =
    CONFIG_MAX_INTERRUPTS / CONFIG_INTERRUPTS_BITMAP_BITS_PER_WORD;

pub const CONFIG_NAME_MAXLEN: usize = 32;
pub const CONFIG_MAX_ZONES: usize = 32;
pub const CONFIG_MAX_IVC_CONFIGS: usize = 2;
pub const CONFIG_PCI_BUS_MAXNUM: usize = 4;
pub const CONFIG_MAX_PCI_DEV: usize = 32;

pub const IVC_PROTOCOL_USER: u32 = 0x0;
pub const IVC_PROTOCOL_HVISOR: u32 = 0x1;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvConfigMemoryRegion {
    pub mem_type: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub size: u64,
}

#[repr(u32)]
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum VpciDevType {
    #[default]
    Physical = 0,
    StandardVdev = 1,
    VirtioRng = 2,
    VirtioBlk = 3,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvPciDevConfig {
    pub domain: u8,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub v_bus: u8,
    pub v_device: u8,
    pub v_function: u8,
    pub dev_type: VpciDevType,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvPciConfig {
    pub ecam_base: u64,
    pub ecam_size: u64,
    pub io_base: u64,
    pub io_size: u64,
    pub pci_io_base: u64,
    pub mem32_base: u64,
    pub mem32_size: u64,
    pub pci_mem32_base: u64,
    pub mem64_base: u64,
    pub mem64_size: u64,
    pub pci_mem64_base: u64,
    pub bus_range_begin: u32,
    pub bus_range_end: u32,
    pub domain: u8,
}

impl HvPciConfig {
    pub const fn new_empty() -> Self {
        Self {
            ecam_base: 0,
            ecam_size: 0,
            io_base: 0,
            io_size: 0,
            pci_io_base: 0,
            mem32_base: 0,
            mem32_size: 0,
            pci_mem32_base: 0,
            mem64_base: 0,
            mem64_size: 0,
            pci_mem64_base: 0,
            bus_range_begin: 0,
            bus_range_end: 0,
            domain: 0,
        }
    }
}

#[repr(C)]
#[derive(Debug, Copy, Clone, Default)]
pub struct HvIvcConfig {
    pub ivc_id: u32,
    pub peer_id: u32,
    pub control_table_ipa: u64,
    pub shared_mem_ipa: u64,
    pub rw_sec_size: u32,
    pub out_sec_size: u32,
    pub interrupt_num: u32,
    pub max_peers: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvZoneBootMode {
    pub zone_id: u32,
    pub multiboot_enabled: u32,
    pub multiboot_info_paddr: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ZoneInfo {
    pub zone_id: u32,
    pub cpus: u64,
    pub name: [u8; CONFIG_NAME_MAXLEN],
    pub is_err: u8,
}

/// Transport-neutral request for `HyperCallCode::HvZoneResolveRam`.
///
/// Validates that `(zone_id, zone_generation)` refers to a live, non-stopping
/// zone instance and that `[ipa, ipa + len)` lies within its assigned RAM,
/// returning the translated host physical address in `pa`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvZoneRamRequest {
    pub ipa: u64,
    pub len: u64,
    pub zone_id: u32,
    pub zone_generation: u32,
    pub pa: u64,
}
