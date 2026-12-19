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
    arch::cpu::{cpuid_to_mpidr_affinity, this_cpu_id},
    consts::{MAX_CPU_NUM, MAX_ZONE_NUM, PAGE_SIZE},
    device::irqchip::{LpiId, Phys, HOST_DOORBELL_SGI, LPI_BASE, MAINTENANCE_INTERRUPT},
    memory::Frame,
    zone::this_zone_id,
};
use alloc::vec::Vec;
use core::ptr;
use spin::{mutex::Mutex, Lazy, Once};

use super::{
    gicd::{
        GICD_ICACTIVER, GICD_ICENABLER, GICD_ICFGR, GICD_ICPENDR, GICD_IGROUPR, GICD_IPRIORITYR,
        GICD_ISACTIVER, GICD_ISENABLER, GICD_ISPENDR, GICD_TYPER,
    },
    host_gicd_base, host_gicr_base,
};

pub const GICR_CTLR: usize = 0x0000;
pub const GICR_IIDR: usize = 0x0004;
pub const GICR_TYPER: usize = 0x0008;
pub const GICR_STATUSR: usize = 0x0010;
pub const GICR_WAKER: usize = 0x0014;
pub const GICR_SETLPIR: usize = 0x0040;
pub const GICR_CLRLPIR: usize = 0x0048;
pub const GICR_INVLPIR: usize = 0x00a0;
pub const GICR_INVALLR: usize = 0x00b0;
pub const GICR_SYNCR: usize = 0x00c0;
pub const GICR_PIDR2: usize = 0xffe8;
pub const GICR_SGI_BASE: usize = 0x10000;

pub const GICR_IGROUPR: usize = GICD_IGROUPR;
pub const GICR_ISENABLER: usize = GICD_ISENABLER;
pub const GICR_ICENABLER: usize = GICD_ICENABLER;
pub const GICR_ISPENDR: usize = GICD_ISPENDR;
pub const GICR_ICPENDR: usize = GICD_ICPENDR;
pub const GICR_ISACTIVER: usize = GICD_ISACTIVER;
pub const GICR_ICACTIVER: usize = GICD_ICACTIVER;
pub const GICR_IPRIORITYR: usize = GICD_IPRIORITYR;
pub const GICR_ICFGR: usize = GICD_ICFGR;
pub const GICR_TYPER_LAST: usize = 1 << 4;

pub const GICR_PROPBASER: usize = 0x0070;
pub const GICR_PENDBASER: usize = 0x0078;

pub fn enable_ipi() {
    let base = host_gicr_base(this_cpu_id()) + GICR_SGI_BASE;

    unsafe {
        let gicr_waker = (base + GICR_WAKER) as *mut u32;
        gicr_waker.write_volatile(gicr_waker.read_volatile() & !0x02);
        while gicr_waker.read_volatile() & 0x04 != 0 {}

        let gicr_igroupr0 = (base + GICR_IGROUPR) as *mut u32;
        // hvisor handles Group 1 interrupts, and guest writes to
        // GICR_IGROUPR0 are not forwarded. Initialize the local
        // interrupt groups explicitly instead of relying on firmware.
        gicr_igroupr0.write_volatile(u32::MAX);

        let gicr_isenabler0 = (base + GICR_ISENABLER) as *mut u32;
        let gicr_ipriorityr0 = (base + GICR_IPRIORITYR) as *mut u32;
        for irq_id in [HOST_DOORBELL_SGI.raw(), MAINTENANCE_INTERRUPT.raw()] {
            let reg = irq_id / 4;
            let offset = irq_id % 4 * 8;
            let mask = ((1 << 8) - 1) << offset;
            let p = gicr_ipriorityr0.add(reg as _);
            let prio = p.read_volatile();

            p.write_volatile((prio & !mask) | (0x01 << offset));

            gicr_isenabler0.write_volatile(1 << irq_id);
        }
    }
}

pub struct LpiPropTable {
    phy_addr: usize,
    frame: Frame,
    baser_list: [usize; MAX_ZONE_NUM],
}

impl LpiPropTable {
    fn new() -> Self {
        let gicd_typer =
            unsafe { ptr::read_volatile((host_gicd_base() + GICD_TYPER) as *const u32) };
        let id_bits = (gicd_typer >> 19) & 0x1f;
        let page_num: usize = ((1 << (id_bits + 1)) - 8192) / PAGE_SIZE;
        assert!(
            super::lpi::PT_LPI_SLOTS <= page_num * PAGE_SIZE,
            "CONFIG_PASSTHROUGH_LPI_SLOTS exceeds the LPIs of GICD_TYPER.IDbits"
        );
        let f = Frame::new_contiguous(page_num, 0).unwrap();
        let propreg = f.start_paddr() | 0x78f;
        for id in 0..MAX_CPU_NUM {
            let propbaser = host_gicr_base(id) + GICR_PROPBASER;
            unsafe {
                ptr::write_volatile(propbaser as *mut u64, propreg as _);
            }
        }
        Self {
            phy_addr: f.start_paddr(),
            frame: f,
            baser_list: [0; MAX_ZONE_NUM],
        }
    }

    fn set_prop_baser(&mut self, zone_id: usize, value: usize) {
        assert!(zone_id < MAX_ZONE_NUM, "Invalid zone id!");
        self.baser_list[zone_id] = value;
    }

    fn read_prop_baser(&self, zone_id: usize) -> usize {
        assert!(zone_id < MAX_ZONE_NUM, "Invalid zone id!");
        self.baser_list[zone_id]
    }

    fn enable_one_lpi(&self, pintid: Phys<LpiId>) {
        let addr = self.phy_addr + (pintid.raw() - LPI_BASE) as usize;
        let val: u8 = 0b1;
        // no priority
        unsafe {
            ptr::write_volatile(addr as *mut u8, val as _);
        }
    }
}

pub static LPT: Once<Mutex<LpiPropTable>> = Once::new();

pub fn init_lpi_prop() {
    LPT.call_once(|| Mutex::new(LpiPropTable::new()));
}

pub fn set_prop_baser(value: usize) {
    let mut lpt = LPT.get().unwrap().lock();
    lpt.set_prop_baser(this_zone_id(), value);
}

pub fn read_prop_baser() -> usize {
    let lpt = LPT.get().unwrap().lock();
    lpt.read_prop_baser(this_zone_id())
}

pub fn enable_one_lpi(pintid: Phys<LpiId>) {
    let lpt = LPT.get().unwrap().lock();
    lpt.enable_one_lpi(pintid);
}

pub struct GicrBaseLayout {
    cpu_bases: Vec<usize>,
    unused_bases: Vec<usize>,
}

impl GicrBaseLayout {
    pub fn cpu_bases(&self) -> Vec<usize> {
        self.cpu_bases.clone()
    }

    pub fn unused_bases(&self) -> Vec<usize> {
        self.unused_bases.clone()
    }
}

fn cpuid_to_gicr_affinity(cpu_id: usize) -> u64 {
    let (aff3, aff2, aff1, aff0) = cpuid_to_mpidr_affinity(cpu_id as u64);
    (aff3 << 24) | (aff2 << 16) | (aff1 << 8) | aff0
}

fn read_gicr_affinity(base: usize) -> u64 {
    let typer = unsafe {
        core::ptr::read_volatile(
            (base + crate::device::irqchip::gic::v3::gicr::GICR_TYPER) as *const u64,
        )
    };
    (typer & crate::device::irqchip::gic::v3::GICR_TYPER_AFFINITY_VALUE_MASK)
        >> crate::device::irqchip::gic::v3::GICR_TYPER_AFFINITY_VALUE_SHIFT
}

fn gicr_base_layout() -> GicrBaseLayout {
    // info!("Calculating GICR base layout...");
    let gic = crate::device::irqchip::gic::v3::GIC.get().unwrap();
    let possible_num = gic.gicr_size / crate::device::irqchip::gic::v3::PER_GICR_SIZE;
    let cpu_affinities: [u64; MAX_CPU_NUM] = core::array::from_fn(cpuid_to_gicr_affinity);

    let mut cpu_bases = vec![None; MAX_CPU_NUM];
    let mut unused_bases = Vec::new();
    let mut found_cpus = 0;
    let mut curr_base = gic.gicr_base;

    for idx in 0..possible_num {
        let affinity = read_gicr_affinity(curr_base);
        if let Some(cpu_id) = cpu_affinities.iter().position(|&aff| aff == affinity) {
            if cpu_bases[cpu_id].is_none() {
                found_cpus += 1;
            }
            cpu_bases[cpu_id] = Some(curr_base);
        } else {
            unused_bases.push(curr_base);
        }

        curr_base += crate::device::irqchip::gic::v3::PER_GICR_SIZE;

        // Once all CPUs are matched, remaining GICR frames are all treated as unused.
        if found_cpus == MAX_CPU_NUM {
            for _ in (idx + 1)..possible_num {
                unused_bases.push(curr_base);
                curr_base += crate::device::irqchip::gic::v3::PER_GICR_SIZE;
            }
            break;
        }
    }

    if found_cpus != MAX_CPU_NUM {
        panic!(
            "Could not find GICR for all CPUs, only found {}",
            found_cpus
        );
    }

    GicrBaseLayout {
        cpu_bases: cpu_bases.into_iter().map(Option::unwrap).collect(),
        unused_bases,
    }
}

pub(super) static GICR_BASE_LAYOUT: Lazy<GicrBaseLayout> = Lazy::new(gicr_base_layout);
