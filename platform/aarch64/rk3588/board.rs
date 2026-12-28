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
    arch::{
        mmu::MemoryType,
        zone::{GicConfig, Gicv3Config, HvArchZoneConfig, UefiConfig},
    },
    config::*,
    pci::vpci_dev::VpciDevType,
};

use crate::pci_dev;

// [   17.796762]   node   0: [mem 0x0000000000200000-0x000000000047ffff]
// [   17.797335]   node   0: [mem 0x0000000000480000-0x000000000087ffff]
// [   17.797907]   node   0: [mem 0x0000000000880000-0x00000000083fffff]
// [   17.798479]   node   0: [mem 0x0000000009400000-0x00000000efffffff]
// [   17.799053]   node   0: [mem 0x0000000100000000-0x00000003fbffffff]
// [   17.799628]   node   0: [mem 0x00000003fc500000-0x00000003ffefffff]
// [   17.800200]   node   0: [mem 0x00000004f0000000-0x00000004ffffffff]

pub const BOARD_NAME: &str = "rk3588";

pub const BOARD_NCPUS: usize = 8;
pub const BOARD_UART_BASE: u64 = 0xfeb50000;

#[rustfmt::skip]
pub static BOARD_MPIDR_MAPPINGS: [u64; BOARD_NCPUS] = [
    0x0,     // cpu0
    0x100,   // cpu1
    0x200,   // cpu2
    0x300,   // cpu3
    0x400,   // cpu4
    0x500,   // cpu5
    0x600,   // cpu6
    0x700,   // cpu7
];

/// Early boot cache invalidate mask (per CPU): bit0->L1(D), bit1->L2, bit2->L3.
pub static BOARD_EARLY_CACHE_INVALIDATE_MASKS: [u64; BOARD_NCPUS] = [0b111; BOARD_NCPUS];

/// The physical memory layout of the board.
/// Each address should align to 2M (0x200000).
/// Addresses must be in ascending order.
#[rustfmt::skip]
pub const BOARD_PHYSMEM_LIST: &[(u64, u64, MemoryType)] = &[
 // (       start,           end,                type)
    (         0x0,    0xf0000000,  MemoryType::Normal),
    (  0xf0000000,   0x100000000,  MemoryType::Device),
    ( 0x100000000,   0x3fc000000,  MemoryType::Normal),
    // BOARD_PHYSMEM_LIST is the EL2 linear map and must stay 2 MiB aligned.
    // Cover the root zone RAM at 0x3fc500000..0x3ffefffff with an aligned superset.
    ( 0x3fc400000,   0x400000000,  MemoryType::Normal),
    ( 0x4f0000000,   0x500000000,  MemoryType::Normal),
];

pub const ROOT_ZONE_DTB_ADDR: u64 = 0x10000000;
pub const ROOT_ZONE_KERNEL_ADDR: u64 = 0x09400000;
pub const ROOT_ZONE_ENTRY: u64 = 0x09400000;
pub const ROOT_ZONE_CPUS: u64 = (1 << 0) | (1 << 1);

pub const ROOT_ZONE_NAME: &str = "root-linux";

pub const ROOT_ZONE_MEMORY_REGIONS: &[HvConfigMemoryRegion] = &[
    HvConfigMemoryRegion {
        mem_type: MEM_TYPE_RAM,
        physical_start: 0x100000,
        virtual_start: 0x100000,
        size: 0xf0000,
    },
    HvConfigMemoryRegion {
        mem_type: MEM_TYPE_RAM,
        physical_start: 0x200000,
        virtual_start: 0x200000,
        size: 0x280000,
    },
    // Keep the boot image, per-CPU stacks and EL2 frame pool (including IVC
    // pages) out of the identity map. See /reserved-memory/hvisor@480000.
    HvConfigMemoryRegion {
        mem_type: MEM_TYPE_RAM,
        physical_start: 0x5000000,
        virtual_start: 0x5000000,
        size: 0x3400000,
    },
    HvConfigMemoryRegion {
        mem_type: MEM_TYPE_RAM,
        physical_start: 0x9400000,
        virtual_start: 0x9400000,
        size: 0xe6c00000,
    },
    HvConfigMemoryRegion {
        mem_type: MEM_TYPE_RAM,
        physical_start: 0x100000000,
        virtual_start: 0x100000000,
        size: 0x2fc000000,
    },
    HvConfigMemoryRegion {
        mem_type: MEM_TYPE_RAM,
        physical_start: 0x3fc500000,
        virtual_start: 0x3fc500000,
        size: 0x3a00000,
    },
    HvConfigMemoryRegion {
        mem_type: MEM_TYPE_RAM,
        physical_start: 0x4f0000000,
        virtual_start: 0x4f0000000,
        size: 0x10000000,
    },
    HvConfigMemoryRegion {
        mem_type: MEM_TYPE_IO,
        physical_start: 0xfc000000,
        virtual_start: 0xfc000000,
        size: 0x2000000,
    },
    HvConfigMemoryRegion {
        mem_type: MEM_TYPE_IO,
        physical_start: 0xfe800000,
        virtual_start: 0xfe800000,
        size: 0x800000,
    },
    HvConfigMemoryRegion {
        mem_type: MEM_TYPE_IO,
        physical_start: 0xfe000000,
        virtual_start: 0xfe000000,
        size: 0x600000,
    },
    // HvConfigMemoryRegion {
    //     mem_type: MEM_TYPE_RAM,
    //     physical_start: 0x0000000000200000,
    //     virtual_start: 0x0000000000200000,
    //     size: 0x00000000083fffff - 0x0000000000200000 + 1,
    // }, // ram
    // HvConfigMemoryRegion {
    //     mem_type: MEM_TYPE_RAM,
    //     physical_start: 0x0000000009400000,
    //     virtual_start: 0x0000000009400000,
    //     size: 0x00000000efffffff - 0x0000000009400000 + 1,
    // }, // ram
    // HvConfigMemoryRegion {
    //     mem_type: MEM_TYPE_RAM,
    //     physical_start: 0x0000000100000000,
    //     virtual_start: 0x0000000100000000,
    //     size: 0x00000003fbffffff - 0x0000000100000000 + 1,
    // }, // ram
    // HvConfigMemoryRegion {
    //     mem_type: MEM_TYPE_RAM,
    //     physical_start: 0x00000003fc500000,
    //     virtual_start: 0x00000003fc500000,
    //     size: 0x00000003ffefffff - 0x00000003fc500000 + 1,
    // }, // ram
    // HvConfigMemoryRegion {
    //     mem_type: MEM_TYPE_RAM,
    //     physical_start: 0x00000004f0000000,
    //     virtual_start: 0x00000004f0000000,
    //     size: 0x00000004ffffffff - 0x00000004f0000000 + 1,
    // }, // ram
    // HvConfigMemoryRegion {
    //     mem_type: MEM_TYPE_IO,
    //     physical_start: 0xfeb50000,
    //     virtual_start: 0xfeb50000,
    //     size: 0x100,
    // }, // uart
    // HvConfigMemoryRegion {
    //     mem_type: MEM_TYPE_IO,
    //     physical_start: 0xfd000000,
    //     virtual_start: 0xfd000000,
    //     size: 0x1000000,
    // },
    // HvConfigMemoryRegion {
    //     mem_type: MEM_TYPE_IO,
    //     physical_start: 0x100000,
    //     virtual_start: 0x100000,
    //     size: 0x100000,
    // }
];

pub const IRQ_WAKEUP_VIRTIO_DEVICE: usize = 32 + 0x20;
const IVC_IRQ: u32 = 32 + 0x21;
// pub const ROOT_ZONE_IRQS_BITMAP: [u32; 10] = [39, 64, 235, 237, 309, 312, 360, 365, 429, 455];
pub const ROOT_ZONE_IRQS_BITMAP: &[BitmapWord] = &get_irqs_bitmap(&[
    39, 41, 42, 43, 45, 46, 64, IVC_IRQ, 120, 121, 235, 237, 247, 248, 250, 251, 252, 265, 266, 309, 312,
    313, 355, 360, 365, 423, 424, 425, 429, 455,
]);

pub const ROOT_ARCH_ZONE_CONFIG: HvArchZoneConfig = HvArchZoneConfig {
    is_aarch32: 0,
    gic_config: GicConfig::Gicv3(Gicv3Config {
        gicd_base: 0xfe600000,
        gicd_size: 0x10000,
        gicr_base: 0xfe680000,
        gicr_size: 0x100000,
        // The RK3588 guest DT exposes only GICD and GICR. 0x8080000 is RAM.
        gits_base: 0,
        gits_size: 0,
    }),
    uefi_config: UefiConfig::NoUefi
};

pub const ROOT_PCI_CONFIG: HvPciConfig = HvPciConfig {
    bus_range_begin: 0x0,
    bus_range_end: 0x1f,
    ecam_base: 0x4010000000,
    ecam_size: 0x10000000,
    io_base: 0x3eff0000,
    io_size: 0x10000,
    pci_io_base: 0x0,
    mem32_base: 0x10000000,
    mem32_size: 0x2eff0000,
    pci_mem32_base: 0x10000000,
    mem64_base: 0x8000000000,
    mem64_size: 0x8000000000,
    pci_mem64_base: 0x8000000000,
    domain: 0x0,
};

// Three guest IPA pages immediately above low RAM, outside all passthrough
// windows. EL2 traps the first page and backs each peer's output with a frame.
pub const ROOT_ZONE_IVC_CONFIG: [HvIvcConfig; 1] = [HvIvcConfig {
    ivc_id: 0,
    peer_id: 0,
    control_table_ipa: 0xf0000000,
    shared_mem_ipa: 0xf0001000,
    rw_sec_size: 0,
    out_sec_size: 0x1000,
    interrupt_num: IVC_IRQ,
    max_peers: 2,
}];

pub const ROOT_PCI_DEVS: [HvPciDevConfig; 2] = [
    pci_dev!(0x0, 0x0, 0x0, 0x0 => 0x0, 0x0, 0x0, VpciDevType::Physical),
    pci_dev!(0x0, 0x0, 0x1, 0x0 => 0x0, 0x1, 0x0, VpciDevType::Physical),
];
