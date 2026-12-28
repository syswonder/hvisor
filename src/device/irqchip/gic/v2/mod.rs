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
//    Hangqi Ren <2572131118@qq.com>
use crate::arch::zone::{GicConfig, Gicv2Config, HvArchZoneConfig};
use crate::consts::MAX_CPU_NUM;
use crate::device::irqchip::gic::v2::gicc::gicc_init;
use crate::device::irqchip::gic::v2::gicc::GICC;
use crate::device::irqchip::gic::v2::gicd::gicd_init;
use crate::device::irqchip::gic::v2::gicd::GICD;
use crate::device::irqchip::gic::v2::gich::gich_init;
use crate::device::irqchip::gic::v2::gicv::gicv_init;
use crate::platform::ROOT_ARCH_ZONE_CONFIG;
use crate::zone::Zone;
use spin::Once;

// SGI sources and GICD_ITARGETSR are 8-bit CPU masks.
const _: () = assert!(MAX_CPU_NUM <= 8, "GICv2 supports at most 8 CPUs");

// GIC Distributor Definition.
pub mod gicd;

// GIC CPU Interface Definition.
pub mod gicc;

// Virtual GIC realization.
pub mod vgic;

// Physical GIC realization.
pub mod gic;

// GIC List register management.
pub mod lr;

// GIC Hypervisor Interface Definition.
pub mod gich;

// GIC Virtual CPU Interface Definition.
pub mod gicv;

// GIC Reference warp.
mod gic_ref;

pub struct Gicv2 {
    gicd_base: usize,
    gicc_base: usize,
    gich_base: usize,
    gicv_base: usize,
}

pub static GICV2: Once<Gicv2> = Once::new();

// get base address of GIC and initialize GIC Structs.
pub fn primary_init_early() {
    match ROOT_ARCH_ZONE_CONFIG.gic_config {
        GicConfig::Gicv3(_) => {
            panic!("GICv3 is not supported in this version of hvisor");
        }
        GicConfig::Gicv2(ref gicv2_config) => {
            info!("GICv2 detected");
            let gicd_base = gicv2_config.gicd_base as usize;
            /*
             * Some boards have the GIC CPU interface registers alias, which will overlap DIR register, so we need to add an offset to
             * find the last gic cpu alias region.
             * ref: https://github.com/Xilinx/qemu-devicetrees/commit/09d4c3200538dc90082fbda9289e2af9794b9a28
             */
            let gicc_base = (gicv2_config.gicc_base + gicv2_config.gicc_offset) as usize;
            let gich_base = gicv2_config.gich_base as usize;
            let gicv_base = gicv2_config.gicv_base as usize;
            GICV2.call_once(|| Gicv2 {
                gicd_base,
                gicc_base,
                gich_base,
                gicv_base,
            });
            gicd_init(gicd_base);
            gicc_init(gicc_base);
            gich_init(gich_base);
            gicv_init(gicv_base);
            info!(
                "GIC Distributor base: {:#x}, size: {:#x}",
                GICV2.get().unwrap().gicd_base,
                gicv2_config.gicd_size
            );
            info!(
                "GIC CPU Interface base: {:#x}, size: {:#x}",
                GICV2.get().unwrap().gicc_base,
                gicv2_config.gicc_size
            );
            info!("GIC CPU Interface offset: {:#x}", gicv2_config.gicc_offset);
            info!(
                "GIC Hypervisor Interface base: {:#x}, size: {:#x}",
                GICV2.get().unwrap().gich_base,
                gicv2_config.gich_size
            );
            info!(
                "GIC Virtual CPU Interface base: {:#x}, size: {:#x}",
                GICV2.get().unwrap().gicv_base,
                gicv2_config.gicv_size
            );
        }
    };
}

pub fn percpu_init() {
    GICC.get().unwrap().init();
}

pub fn primary_init_late() {
    GICD.get().unwrap().global_init();
}
impl Zone {
    pub fn arch_irqchip_reset(&self) {
        // todo
        panic!("todo: arch_irqchip_reset")
    }
}

/// Source CPU of a guest SGI; GICv2 allows CPUs 0-7.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SgiSource(u8);

impl SgiSource {
    pub const fn new(cpu: usize) -> Option<Self> {
        if cpu < MAX_CPU_NUM {
            Some(Self(cpu as u8))
        } else {
            None
        }
    }

    pub const fn bit(self) -> u8 {
        1 << self.0
    }
}
