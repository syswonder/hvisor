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
//  Solicey <lzoi_lth@163.com>

use crate::{
    arch::{
        acpi::try_get_cpu_id,
        cpu::{this_apic_id, this_cpu_id},
        zone::HvArchZoneConfig,
    },
    cpu_data::this_zone,
    device::irqchip::pic::ioapic_state::{Delivery, IoApicState},
    device::irqchip::pic::post_guest_vector,
    error::HvResult,
    memory::{GuestPhysAddr, MMIOAccess},
    platform::ROOT_ZONE_IOAPIC_BASE,
    zone::{this_zone_id, IrqLifecycleGuard, IrqPostGuard, Zone},
};
use alloc::vec::Vec;
use bit_field::BitField;
use spin::{Mutex, Once};
use x2apic::ioapic::IoApic;
use x86_64::instructions::port::Port;

pub mod irqs {
    pub const UART_COM1_IRQ: u8 = 0x4;
}

#[allow(non_snake_case)]
pub mod IoApicReg {
    pub const ID: u32 = 0x00;
    pub const VERSION: u32 = 0x01;
    pub const ARBITRATION: u32 = 0x02;
    pub const TABLE_BASE: u32 = 0x10;
}

const IOAPIC_MAX_REDIRECT_ENTRIES: u64 = 0x17;

lazy_static::lazy_static! {
    static ref IO_APIC: Mutex<IoApic> = {
        unsafe { Mutex::new(IoApic::new(ROOT_ZONE_IOAPIC_BASE as _)) }
    };
}

static VIRT_IOAPIC: Once<VirtIoApic> = Once::new();

#[derive(Default)]
struct VirtIoApicUnlocked {
    cur_reg: u32,
    state: IoApicState,
}

pub struct VirtIoApic {
    inner: Vec<Mutex<VirtIoApicUnlocked>>,
}

impl VirtIoApic {
    pub fn new(max_zones: usize) -> Self {
        let mut vs = vec![];
        for _ in 0..max_zones {
            let v = Mutex::new(VirtIoApicUnlocked::default());
            vs.push(v)
        }
        Self { inner: vs }
    }

    fn read(&self, gpa: GuestPhysAddr) -> HvResult<u64> {
        // info!("ioapic read! gpa: {:x}", gpa,);
        let zone_id = this_zone_id();
        let ioapic = self.inner.get(zone_id).unwrap();

        if gpa == 0 {
            return Ok(ioapic.lock().cur_reg as _);
        }
        if gpa != 0x10 {
            warn!("ignore vIOAPIC read at offset {:#x}", gpa);
            return Ok(0);
        }

        let inner = ioapic.lock();
        match inner.cur_reg {
            IoApicReg::ID => Ok(0),
            IoApicReg::VERSION => Ok(IOAPIC_MAX_REDIRECT_ENTRIES << 16 | 0x11), // max redirect entries: 0x17, version: 0x11
            IoApicReg::ARBITRATION => Ok(0),
            reg => {
                // Registers 0x03..0x0f are reserved.
                let Some(reg) = reg.checked_sub(IoApicReg::TABLE_BASE) else {
                    return Ok(0);
                };
                let index = (reg >> 1) as usize;
                // info!("ioapic read index: {:x}", index);
                if this_zone_id() != 0 && index == 4 {
                    //FIXME: we do not allow non-root to use uart interrupt
                    return Ok(0xffff_ffff_ffff_ffff);
                }
                if let Some(entry) = inner.state.entry(index) {
                    if reg % 2 == 0 {
                        Ok(entry.get_bits(0..=31))
                    } else {
                        Ok(entry.get_bits(32..=63))
                    }
                } else {
                    Ok(0)
                }
            }
        }
    }

    fn write(&self, gpa: GuestPhysAddr, value: u64, size: usize) -> HvResult {
        /*info!(
            "ioapic write! gpa: {:x}, value: {:x}, size: {:x}",
            gpa, value, size,
        );*/

        let zone_id = this_zone_id();
        let ioapic = self.inner.get(zone_id).unwrap();
        if gpa == 0 {
            ioapic.lock().cur_reg = value as _;
            return Ok(());
        }
        if gpa != 0x10 {
            warn!("ignore vIOAPIC write at offset {:#x}", gpa);
            return Ok(());
        }

        let mut inner = ioapic.lock();
        let mut replay = None;
        match inner.cur_reg {
            IoApicReg::ID | IoApicReg::VERSION | IoApicReg::ARBITRATION => {}
            reg => {
                // Registers 0x03..0x0f are reserved.
                let Some(reg) = reg.checked_sub(IoApicReg::TABLE_BASE) else {
                    return Ok(());
                };
                let index = (reg >> 1) as usize;
                if let Some(entry) = inner.state.entry(index) {
                    let value = if reg % 2 == 0 {
                        value as u32
                    } else {
                        let original_dest = value.get_bits(24..=31);
                        let dest = if let Some(dest_cpu) = try_get_cpu_id(original_dest as usize) {
                            if this_zone().read().cpu_set().contains_cpu(dest_cpu) {
                                original_dest
                            } else {
                                this_apic_id() as u64
                            }
                        } else {
                            this_apic_id() as u64
                        };
                        (value as u32 & 0x00ff_ffff) | ((dest as u32) << 24)
                    };
                    replay = inner.state.write_half(index, reg % 2 != 0, value);
                    if zone_id == 0 {
                        let entry = inner.state.entry(index).unwrap_or(entry);
                        unsafe { configure_gsi_from_raw(index as _, entry) };
                    }
                }
            }
        }
        if let Some(delivery) = replay {
            Self::inject_delivery(delivery, zone_id, false);
        }
        Ok(())
    }

    fn inject_delivery(delivery: Delivery, zone_id: usize, allow_repeat: bool) {
        let zone_cpus = crate::zone::find_zone(zone_id).map(|z| z.read().cpu_set());
        let dest = try_get_cpu_id(delivery.entry.get_bits(56..=63) as usize)
            .filter(|cpu| zone_cpus.as_ref().map_or(false, |s| s.contains_cpu(*cpu)))
            .or_else(|| zone_cpus.as_ref().and_then(|s| s.first_cpu()))
            .unwrap_or_else(this_cpu_id);
        post_guest_vector(
            dest,
            delivery.entry as u8,
            None,
            allow_repeat,
            delivery.level,
        );
    }

    fn pulse(&self, zone_id: usize, irq: usize, allow_repeat: bool) -> bool {
        let Some(ioapic) = self.inner.get(zone_id) else {
            return false;
        };
        let mut inner = ioapic.lock();
        if inner.state.entry(irq).is_none() {
            return false;
        }
        let delivery = inner.state.pulse(irq);
        if let Some(delivery) = delivery {
            Self::inject_delivery(delivery, zone_id, allow_repeat);
        }
        true
    }

    fn set_line(&self, zone_id: usize, irq: usize, high: bool) -> bool {
        let Some(ioapic) = self.inner.get(zone_id) else {
            return false;
        };
        let mut inner = ioapic.lock();
        if inner.state.entry(irq).is_none() {
            return false;
        }
        let delivery = inner.state.set_line(irq, high);
        if let Some(delivery) = delivery {
            Self::inject_delivery(delivery, zone_id, false);
        }
        true
    }

    fn eoi(&self, zone_id: usize, vector: u8) {
        let Some(ioapic) = self.inner.get(zone_id) else {
            return;
        };
        let mut inner = ioapic.lock();
        let deliveries = inner.state.eoi(vector);
        for delivery in deliveries.into_iter().flatten() {
            Self::inject_delivery(delivery, zone_id, false);
        }
    }

    fn reset(&self, zone_id: usize) {
        if let Some(ioapic) = self.inner.get(zone_id) {
            ioapic.lock().state = IoApicState::default();
        }
    }

    fn begin_shutdown(&self, zone_id: usize) {
        if let Some(ioapic) = self.inner.get(zone_id) {
            ioapic.lock().state.begin_shutdown();
        }
    }
}

impl Zone {
    pub fn ioapic_mmio_init(&mut self, arch: &HvArchZoneConfig) {
        if arch.ioapic_base == 0 || arch.ioapic_size == 0 {
            return;
        }
        self.write().mmio_region_register(
            arch.ioapic_base as usize,
            arch.ioapic_size as usize,
            mmio_ioapic_handler,
            arch.ioapic_base as usize,
        );
    }
}

fn mmio_ioapic_handler(mmio: &mut MMIOAccess, _: usize) -> HvResult {
    if mmio.is_write {
        VIRT_IOAPIC
            .get()
            .unwrap()
            .write(mmio.address, mmio.value as _, mmio.size)
    } else {
        mmio.value = VIRT_IOAPIC.get().unwrap().read(mmio.address).unwrap() as _;
        Ok(())
    }
}

unsafe fn configure_gsi_from_raw(irq: u8, raw: u64) {
    // info!("irq={:x} {:x}", irq, raw);
    let mut io_apic = IO_APIC.lock();
    io_apic.set_table_entry(irq, core::mem::transmute(raw));
}

pub fn init_ioapic() {
    // println!("Initializing I/O APIC...");
    unsafe {
        Port::<u8>::new(0x20).write(0xff);
        Port::<u8>::new(0xa0).write(0xff);
    }
}

pub fn init_virt_ioapic(max_zones: usize) {
    VIRT_IOAPIC.call_once(|| VirtIoApic::new(max_zones));
}

/// Pulse an edge on `irq` of zone `zone_id`; the RTE target CPU may be remote.
pub fn ioapic_pulse(
    _irq_post: &IrqPostGuard,
    zone_id: usize,
    irq: usize,
    allow_repeat: bool,
) -> bool {
    VIRT_IOAPIC.get().unwrap().pulse(zone_id, irq, allow_repeat)
}

/// Pulse an edge on `irq` of the current CPU's own zone.
//
// Needs no `IrqPostGuard`: that zone cannot be started or shut down while one of its CPUs
// runs this.
pub fn ioapic_pulse_this_zone(irq: usize, allow_repeat: bool) -> bool {
    VIRT_IOAPIC
        .get()
        .unwrap()
        .pulse(this_zone_id(), irq, allow_repeat)
}

pub fn ioapic_set_line(_irq_post: &IrqPostGuard, zone_id: usize, irq: usize, high: bool) -> bool {
    VIRT_IOAPIC.get().unwrap().set_line(zone_id, irq, high)
}

pub fn ioapic_eoi(zone_id: usize, vector: u8) {
    VIRT_IOAPIC.get().unwrap().eoi(zone_id, vector);
}

pub fn ioapic_reset(_irq_lifecycle: &IrqLifecycleGuard, zone_id: usize) {
    VIRT_IOAPIC.get().unwrap().reset(zone_id);
}

pub fn ioapic_begin_shutdown(zone_id: usize) {
    VIRT_IOAPIC.get().unwrap().begin_shutdown(zone_id);
}
