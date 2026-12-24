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

use core::ptr::{read_volatile, write_volatile};

use crate::device::irqchip::gic::restrict_bitmask_access;
use crate::device::irqchip::SpiId;
use crate::error::HvResult;
use crate::memory::{mmio_perform_access, MMIOAccess};
use spin::Mutex;

pub const GICD_CTLR: usize = 0x0000;
pub const GICD_CTLR_ARE_NS: usize = 1 << 5;
pub const GICD_CTLR_GRP1NS_ENA: usize = 1 << 1;

pub const GICD_TYPER: usize = 0x0004;
pub const GICD_IIDR: usize = 0x0008;
pub const GICD_TYPER2: usize = 0x000c;
pub const GICD_IGROUPR: usize = 0x0080;
pub const GICD_IGRPMODR: usize = 0x0d00;
pub const GICD_ISENABLER: usize = 0x0100;
pub const GICD_ICENABLER: usize = 0x0180;
pub const GICD_ISPENDR: usize = 0x0200;
pub const GICD_ICPENDR: usize = 0x0280;
pub const GICD_ISACTIVER: usize = 0x0300;
pub const GICD_ICACTIVER: usize = 0x0380;
pub const GICD_IPRIORITYR: usize = 0x0400;
pub const GICD_ITARGETSR: usize = 0x0800;
pub const GICD_ICFGR: usize = 0x0c00;
pub const GICD_NSACR: usize = 0x0e00;
pub const GICD_SGIR: usize = 0x0f00;
pub const GICD_CPENDSGIR: usize = 0x0f10;
pub const GICD_SPENDSGIR: usize = 0x0f20;
pub const GICD_IROUTER: usize = 0x6000;

pub const GICDV3_CIDR0: usize = 0xfff0;
pub const GICDV3_PIDR0: usize = 0xffe0;
pub const GICDV3_PIDR2: usize = 0xffe8;
pub const GICDV3_PIDR4: usize = 0xffd0;

/// The GICv3 Distributor register block.
///
/// GICD is global to the machine, not per-CPU. The lock protects read-modify-
/// write transactions on its shared state; plain W1S/W1C writes can use the
/// direct methods without taking it.
#[derive(Debug)]
pub(crate) struct Gicd {
    base: usize,
    lock: Mutex<()>,
}

impl Gicd {
    pub(crate) fn new(base: usize) -> Self {
        Self {
            base,
            lock: Mutex::new(()),
        }
    }

    pub(crate) fn base(&self) -> usize {
        self.base
    }

    fn read(&self, offset: usize) -> u32 {
        unsafe { read_volatile((self.base + offset) as *const u32) }
    }

    fn write(&self, offset: usize, value: u32) {
        unsafe { write_volatile((self.base + offset) as *mut u32, value) }
    }

    /// Perform a guest MMIO access against the physical GICD. The caller is
    /// responsible for applying the zone/mask policy first.
    pub(crate) fn access(&self, mmio: &mut MMIOAccess) {
        mmio_perform_access(self.base, mmio);
    }

    pub(crate) fn read_typer(&self) -> u32 {
        self.read(GICD_TYPER)
    }

    pub(crate) fn enable_gic_are_ns(&self) {
        self.write(
            GICD_CTLR,
            (GICD_CTLR_ARE_NS as u32) | (GICD_CTLR_GRP1NS_ENA as u32),
        );
    }

    pub(crate) fn set_ispender(&self, index: usize, value: u32) {
        self.write(GICD_ISPENDR + index * 4, value);
    }

    /// Perform a zone-masked guest access to this distributor. The GICD lock
    /// is taken internally only for the read-modify-write path.
    pub(crate) fn access_masked(
        &self,
        mmio: &mut MMIOAccess,
        reg_index: usize,
        bits_per_irq: usize,
        is_poke: bool,
    ) -> HvResult {
        restrict_bitmask_access(
            mmio,
            reg_index,
            bits_per_irq,
            is_poke,
            self.base,
            &self.lock,
        )
    }

    /// Clear enable bits for a word of interrupts with W1C semantics.
    pub(crate) fn disable_irq_mask(&self, index: usize, mask: u32) {
        self.write(GICD_ICENABLER + index * 4, mask);
    }

    /// Clear active bits for a word of interrupts with W1C semantics.
    pub(crate) fn clear_active_irq_mask(&self, index: usize, mask: u32) {
        self.write(GICD_ICACTIVER + index * 4, mask);
    }

    /// Clear the active state of one SPI.
    pub(crate) fn clear_active_spi(&self, spi: SpiId) {
        self.write(
            GICD_ICACTIVER + (spi.index() / 32) * 4,
            1 << (spi.index() % 32),
        );
    }
}

pub fn enable_gic_are_ns() {
    super::gicd_ref().enable_gic_are_ns();
}

pub fn set_ispender(index: usize, value: u32) {
    super::gicd_ref().set_ispender(index, value);
}
