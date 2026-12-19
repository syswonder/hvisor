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

//! VirtIO v1.4 MMIO v2 transport state machine (Section 4.2.2).

use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;

use crate::queue::VirtQueue;
use crate::spec::{feature, DeviceStatus, FeatureSet, NotifyData, QueueConfig, VirtioError};
use crate::transport::{VirtioDevice, VirtioTransportHandle};
use crate::zone::{GuestMemory, ZoneInstance};

pub const MMIO_MAGIC_VALUE: u32 = 0x7472_6976;
pub const MMIO_VERSION_MODERN: u32 = 2;

pub const INT_VRING: u32 = 1 << 0;
pub const INT_CONFIG: u32 = 1 << 1;

pub mod reg {
    pub const MAGIC_VALUE: u64 = 0x000;
    pub const VERSION: u64 = 0x004;
    pub const DEVICE_ID: u64 = 0x008;
    pub const VENDOR_ID: u64 = 0x00c;
    pub const DEVICE_FEATURES: u64 = 0x010;
    pub const DEVICE_FEATURES_SEL: u64 = 0x014;
    pub const DRIVER_FEATURES: u64 = 0x020;
    pub const DRIVER_FEATURES_SEL: u64 = 0x024;
    pub const QUEUE_SEL: u64 = 0x030;
    pub const QUEUE_NUM_MAX: u64 = 0x034;
    pub const QUEUE_NUM: u64 = 0x038;
    pub const QUEUE_READY: u64 = 0x044;
    pub const QUEUE_NOTIFY: u64 = 0x050;
    pub const INTERRUPT_STATUS: u64 = 0x060;
    pub const INTERRUPT_ACK: u64 = 0x064;
    pub const STATUS: u64 = 0x070;
    pub const QUEUE_DESC_LOW: u64 = 0x080;
    pub const QUEUE_DESC_HIGH: u64 = 0x084;
    pub const QUEUE_DRIVER_LOW: u64 = 0x090;
    pub const QUEUE_DRIVER_HIGH: u64 = 0x094;
    pub const QUEUE_DEVICE_LOW: u64 = 0x0a0;
    pub const QUEUE_DEVICE_HIGH: u64 = 0x0a4;
    pub const SHM_SEL: u64 = 0x0ac;
    pub const SHM_LEN_LOW: u64 = 0x0b0;
    pub const SHM_LEN_HIGH: u64 = 0x0b4;
    pub const SHM_BASE_LOW: u64 = 0x0b8;
    pub const SHM_BASE_HIGH: u64 = 0x0bc;
    pub const QUEUE_RESET: u64 = 0x0c0;
    pub const CONFIG_GENERATION: u64 = 0x0fc;
    pub const CONFIG_SPACE: u64 = 0x100;
}

pub trait MmioIrqSink: Send + Sync {
    fn assert_irq(&self, zone_id: u32, irq_id: u32);
    fn deassert_irq(&self, _zone_id: u32, _irq_id: u32) {}
}

struct MmioSharedState {
    inst: ZoneInstance,
    dev_id: u32,
    irq_id: u32,
    interrupt_status: AtomicU32,
    config_generation: AtomicU32,
    status: AtomicU8,
    irq_sink: Arc<dyn MmioIrqSink>,
    mem: Arc<dyn GuestMemory>,
}

impl VirtioTransportHandle for MmioSharedState {
    fn zone_instance(&self) -> ZoneInstance {
        self.inst
    }

    fn device_instance_id(&self) -> u32 {
        self.dev_id
    }

    fn signal_used(&self, _queue_index: u16) {
        self.interrupt_status.fetch_or(INT_VRING, Ordering::Release);
        self.irq_sink.assert_irq(self.inst.zone_id, self.irq_id);
    }

    fn notify_config_changed(&self) {
        self.config_generation.fetch_add(1, Ordering::AcqRel);
        self.interrupt_status
            .fetch_or(INT_CONFIG, Ordering::Release);
        self.irq_sink.assert_irq(self.inst.zone_id, self.irq_id);
    }

    fn signal_needs_reset(&self) {
        self.status
            .fetch_or(DeviceStatus::DEVICE_NEEDS_RESET, Ordering::AcqRel);
        self.notify_config_changed();
    }

    fn guest_memory(&self) -> &dyn GuestMemory {
        self.mem.as_ref()
    }
}

pub struct MmioTransport {
    device: Box<dyn VirtioDevice>,
    shared: Arc<MmioSharedState>,
    device_features_sel: u32,
    driver_features_sel: u32,
    driver_features: FeatureSet,
    queue_sel: u32,
    shm_sel: u32,
    queues: Vec<QueueConfig>,
    activated: bool,
}

impl MmioTransport {
    pub fn new(
        device: Box<dyn VirtioDevice>,
        inst: ZoneInstance,
        dev_id: u32,
        irq_id: u32,
        irq_sink: Arc<dyn MmioIrqSink>,
        mem: Arc<dyn GuestMemory>,
    ) -> Self {
        let num_queues = device.num_queues();
        let queues = (0..num_queues)
            .map(|i| QueueConfig {
                index: i,
                size: device.queue_max_size(i),
                ..QueueConfig::default()
            })
            .collect();
        let shared = Arc::new(MmioSharedState {
            inst,
            dev_id,
            irq_id,
            interrupt_status: AtomicU32::new(0),
            config_generation: AtomicU32::new(0),
            status: AtomicU8::new(0),
            irq_sink,
            mem,
        });
        Self {
            device,
            shared,
            device_features_sel: 0,
            driver_features_sel: 0,
            driver_features: FeatureSet::EMPTY,
            queue_sel: 0,
            shm_sel: 0,
            queues,
            activated: false,
        }
    }

    pub fn zone_instance(&self) -> ZoneInstance {
        self.shared.inst
    }

    pub fn status(&self) -> DeviceStatus {
        DeviceStatus::from_bits(self.shared.status.load(Ordering::Acquire))
    }

    pub fn config_generation(&self) -> u32 {
        self.shared.config_generation.load(Ordering::Acquire)
    }

    pub fn transport_handle(&self) -> Arc<dyn VirtioTransportHandle> {
        Arc::clone(&self.shared) as Arc<dyn VirtioTransportHandle>
    }

    pub fn read(&self, offset: u64, size: usize) -> u64 {
        if offset >= reg::CONFIG_SPACE {
            let mut buf = [0u8; 8];
            let n = size.min(8);
            self.device
                .read_config(offset - reg::CONFIG_SPACE, &mut buf[..n]);
            return u64::from_le_bytes(buf);
        }
        if size != 4 {
            return 0;
        }
        let val: u32 = match offset {
            reg::MAGIC_VALUE => MMIO_MAGIC_VALUE,
            reg::VERSION => MMIO_VERSION_MODERN,
            reg::DEVICE_ID => self.device.device_id(),
            reg::VENDOR_ID => self.device.vendor_id(),
            reg::DEVICE_FEATURES => self.device.device_features().bank(self.device_features_sel),
            reg::QUEUE_NUM_MAX => self
                .queues
                .get(self.queue_sel as usize)
                .map(|_| self.device.queue_max_size(self.queue_sel as u16) as u32)
                .unwrap_or(0),
            reg::QUEUE_READY => self
                .queues
                .get(self.queue_sel as usize)
                .map(|q| u32::from(q.ready))
                .unwrap_or(0),
            reg::INTERRUPT_STATUS => self.shared.interrupt_status.load(Ordering::Acquire),
            reg::STATUS => self.shared.status.load(Ordering::Acquire) as u32,
            reg::SHM_LEN_LOW => self
                .device
                .shm_region(self.shm_sel as u8)
                .map(|r| r.len as u32)
                .unwrap_or(u32::MAX),
            reg::SHM_LEN_HIGH => self
                .device
                .shm_region(self.shm_sel as u8)
                .map(|r| (r.len >> 32) as u32)
                .unwrap_or(u32::MAX),
            reg::SHM_BASE_LOW => self
                .device
                .shm_region(self.shm_sel as u8)
                .map(|r| r.base as u32)
                .unwrap_or(u32::MAX),
            reg::SHM_BASE_HIGH => self
                .device
                .shm_region(self.shm_sel as u8)
                .map(|r| (r.base >> 32) as u32)
                .unwrap_or(u32::MAX),
            reg::QUEUE_RESET => 0,
            reg::CONFIG_GENERATION => self.shared.config_generation.load(Ordering::Acquire),
            _ => 0,
        };
        val as u64
    }

    pub fn write(&mut self, offset: u64, value: u64, size: usize) -> Result<(), VirtioError> {
        if offset >= reg::CONFIG_SPACE {
            let bytes = value.to_le_bytes();
            let n = size.min(8);
            self.device
                .write_config(offset - reg::CONFIG_SPACE, &bytes[..n]);
            return Ok(());
        }
        if size != 4 {
            return Ok(());
        }
        let val = value as u32;
        match offset {
            reg::DEVICE_FEATURES_SEL => self.device_features_sel = val,
            reg::DRIVER_FEATURES_SEL => self.driver_features_sel = val,
            reg::DRIVER_FEATURES => {
                if !self.status().contains(DeviceStatus::FEATURES_OK) {
                    self.driver_features.set_bank(self.driver_features_sel, val);
                }
            }
            reg::QUEUE_SEL => self.queue_sel = val,
            reg::QUEUE_NUM => {
                if let Some(q) = self.queues.get_mut(self.queue_sel as usize) {
                    let max = self.device.queue_max_size(q.index);
                    if val > 0 && val <= max as u32 && (val as u16).is_power_of_two() {
                        q.size = val as u16;
                    }
                }
            }
            reg::QUEUE_READY => {
                if let Some(q) = self.queues.get_mut(self.queue_sel as usize) {
                    q.ready = val == 1;
                }
            }
            reg::QUEUE_DESC_LOW => {
                if let Some(q) = self.queues.get_mut(self.queue_sel as usize) {
                    q.desc_gpa = (q.desc_gpa & !0xffff_ffff) | (val as u64);
                }
            }
            reg::QUEUE_DESC_HIGH => {
                if let Some(q) = self.queues.get_mut(self.queue_sel as usize) {
                    q.desc_gpa = (q.desc_gpa & 0xffff_ffff) | ((val as u64) << 32);
                }
            }
            reg::QUEUE_DRIVER_LOW => {
                if let Some(q) = self.queues.get_mut(self.queue_sel as usize) {
                    q.avail_gpa = (q.avail_gpa & !0xffff_ffff) | (val as u64);
                }
            }
            reg::QUEUE_DRIVER_HIGH => {
                if let Some(q) = self.queues.get_mut(self.queue_sel as usize) {
                    q.avail_gpa = (q.avail_gpa & 0xffff_ffff) | ((val as u64) << 32);
                }
            }
            reg::QUEUE_DEVICE_LOW => {
                if let Some(q) = self.queues.get_mut(self.queue_sel as usize) {
                    q.used_gpa = (q.used_gpa & !0xffff_ffff) | (val as u64);
                }
            }
            reg::QUEUE_DEVICE_HIGH => {
                if let Some(q) = self.queues.get_mut(self.queue_sel as usize) {
                    q.used_gpa = (q.used_gpa & 0xffff_ffff) | ((val as u64) << 32);
                }
            }
            reg::SHM_SEL => self.shm_sel = val,
            reg::QUEUE_RESET => {
                if val == 1 && self.driver_features.contains(feature::RING_RESET) {
                    let qidx = self.queue_sel as u16;
                    if let Some(q) = self.queues.get_mut(qidx as usize) {
                        self.device.reset_queue(qidx)?;
                        q.ready = false;
                        q.desc_gpa = 0;
                        q.avail_gpa = 0;
                        q.used_gpa = 0;
                    }
                }
            }
            reg::QUEUE_NOTIFY => {
                if self.activated && !self.status().contains(DeviceStatus::DEVICE_NEEDS_RESET) {
                    let qidx = (val & 0xffff) as u16;
                    let data = NotifyData {
                        queue_index: qidx,
                        raw: val,
                    };
                    if let Err(err) = self.device.notify_queue(qidx, data) {
                        if matches!(
                            err,
                            VirtioError::InvalidDescriptor(_) | VirtioError::OutOfBoundsDma { .. }
                        ) {
                            self.shared.signal_needs_reset();
                        }
                        return Err(err);
                    }
                }
            }
            reg::INTERRUPT_ACK => {
                let remaining = self
                    .shared
                    .interrupt_status
                    .fetch_and(!val, Ordering::AcqRel)
                    & !val;
                if remaining == 0 {
                    self.shared
                        .irq_sink
                        .deassert_irq(self.shared.inst.zone_id, self.shared.irq_id);
                }
            }
            reg::STATUS => self.handle_status_write(val as u8)?,
            _ => {}
        }
        Ok(())
    }

    fn handle_status_write(&mut self, new_bits: u8) -> Result<(), VirtioError> {
        if new_bits == 0 {
            self.reset();
            return Ok(());
        }

        let old = self.status();
        let mut next = DeviceStatus::from_bits(new_bits);

        if next.contains(DeviceStatus::FEATURES_OK) && !old.contains(DeviceStatus::FEATURES_OK) {
            let offered = self.device.device_features();
            let accepted = self.driver_features.intersect(&offered);
            if !self.driver_features.is_subset_of(&offered)
                || self.device.finalize_features(&accepted).is_err()
            {
                next.remove(DeviceStatus::FEATURES_OK);
            } else {
                self.driver_features = accepted;
            }
        }

        self.shared.status.store(next.bits(), Ordering::Release);

        if next.contains(DeviceStatus::DRIVER_OK) && !self.activated {
            let event_idx = self.driver_features.contains(feature::RING_EVENT_IDX);
            let mut vqs = Vec::with_capacity(self.queues.len());
            for cfg in &self.queues {
                vqs.push(VirtQueue::new(*cfg, event_idx)?);
            }
            let handle = self.transport_handle();
            self.device.activate(handle, vqs)?;
            self.activated = true;
        }
        Ok(())
    }

    pub fn reset(&mut self) {
        self.device.reset();
        self.activated = false;
        self.device_features_sel = 0;
        self.driver_features_sel = 0;
        self.driver_features = FeatureSet::EMPTY;
        self.queue_sel = 0;
        self.shm_sel = 0;
        self.shared.status.store(0, Ordering::Release);
        self.shared.interrupt_status.store(0, Ordering::Release);
        self.shared.config_generation.store(0, Ordering::Release);
        for q in &mut self.queues {
            q.size = self.device.queue_max_size(q.index);
            q.desc_gpa = 0;
            q.avail_gpa = 0;
            q.used_gpa = 0;
            q.ready = false;
        }
        self.shared
            .irq_sink
            .deassert_irq(self.shared.inst.zone_id, self.shared.irq_id);
    }

    pub fn close(&mut self) {
        self.device.close();
        self.activated = false;
        self.shared.status.store(0, Ordering::Release);
    }
}
