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

//! VirtIO MMIO transport (modern, version 2).
//!
//! The transport owns only the guest-visible control plane and queue
//! configuration. It deliberately does not parse virtqueue descriptors:
//! that data-plane work belongs to the backend.

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU32, Ordering};

use hvisor_abi::virtio::mmio::{
    reg, INT_CONFIG, INT_VRING, MMIO_CONFIG_SPACE, MMIO_MAGIC_VALUE, MMIO_VERSION_MODERN,
};
use hvisor_abi::virtio::spec::{feature, status};
use spin::Mutex;

use crate::error::HvResult;

use super::spec::{DeviceStatus, FeatureSet, NotifyData, QueueConfig, ShmRegion};
use super::transport::{IrqSink, VirtioDevice, VirtioTransportHandle};

struct InterruptState {
    status: u32,
    asserted: bool,
}

struct MmioSharedState {
    device_id: u32,
    zone_id: u32,
    irq_id: u32,
    interrupt: Mutex<InterruptState>,
    config_generation: AtomicU32,
    generation: AtomicU32,
    status: Mutex<u8>,
    irq_sink: Arc<dyn IrqSink>,
}

struct MmioTransportHandle {
    shared: Arc<MmioSharedState>,
    generation: u32,
}

impl VirtioTransportHandle for MmioTransportHandle {
    fn device_id(&self) -> u32 {
        self.shared.device_id
    }

    fn zone_id(&self) -> u32 {
        self.shared.zone_id
    }

    fn signal_used(&self, _queue: u16) {
        if self.shared.generation.load(Ordering::Acquire) != self.generation {
            return;
        }
        let mut interrupt = self.shared.interrupt.lock();
        interrupt.status |= INT_VRING;
        if !interrupt.asserted {
            interrupt.asserted = true;
            self.shared
                .irq_sink
                .assert_irq(self.shared.zone_id, self.shared.irq_id);
        }
    }

    fn notify_config_changed(&self) {
        if self.shared.generation.load(Ordering::Acquire) != self.generation {
            return;
        }
        self.shared.config_generation.fetch_add(1, Ordering::AcqRel);
        let mut interrupt = self.shared.interrupt.lock();
        interrupt.status |= INT_CONFIG;
        if !interrupt.asserted {
            interrupt.asserted = true;
            self.shared
                .irq_sink
                .assert_irq(self.shared.zone_id, self.shared.irq_id);
        }
    }

    fn signal_needs_reset(&self) {
        if self.shared.generation.load(Ordering::Acquire) != self.generation {
            return;
        }
        *self.shared.status.lock() |= status::DEVICE_NEEDS_RESET;
        self.notify_config_changed();
    }
}

/// A modern MMIO transport instance for one VirtIO device.
pub struct MmioTransport {
    device: Box<dyn VirtioDevice>,
    shared: Arc<MmioSharedState>,
    device_features_sel: u32,
    driver_features_sel: u32,
    driver_features: FeatureSet,
    queue_sel: u16,
    shm_sel: u8,
    queues: Vec<QueueConfig>,
    activated: bool,
}

impl MmioTransport {
    pub fn new(
        device: Box<dyn VirtioDevice>,
        zone_id: u32,
        irq_id: u32,
        irq_sink: Arc<dyn IrqSink>,
    ) -> Self {
        let num_queues = device.num_queues();
        let mut queues = Vec::with_capacity(num_queues as usize);
        for index in 0..num_queues {
            queues.push(QueueConfig {
                index,
                ..QueueConfig::default()
            });
        }
        let device_id = device.device_id();
        let shared = Arc::new(MmioSharedState {
            device_id,
            zone_id,
            irq_id,
            interrupt: Mutex::new(InterruptState {
                status: 0,
                asserted: false,
            }),
            config_generation: AtomicU32::new(0),
            generation: AtomicU32::new(0),
            status: Mutex::new(0),
            irq_sink,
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

    pub fn status(&self) -> DeviceStatus {
        DeviceStatus::from_bits(*self.shared.status.lock())
    }

    fn queue(&self, index: u16) -> Option<&QueueConfig> {
        self.queues.get(index as usize)
    }

    fn shm_region(&self) -> Option<ShmRegion> {
        self.device.shm_region(self.shm_sel)
    }

    fn new_handle(&self) -> Arc<dyn VirtioTransportHandle> {
        let generation = self
            .shared
            .generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        Arc::new(MmioTransportHandle {
            shared: self.shared.clone(),
            generation,
        })
    }

    pub fn read(&self, offset: u64, size: usize) -> u64 {
        if offset >= MMIO_CONFIG_SPACE {
            if size == 0 || size > 8 {
                return 0;
            }
            let mut bytes = [0u8; 8];
            self.device
                .read_config(offset - MMIO_CONFIG_SPACE, &mut bytes[..size]);
            return u64::from_le_bytes(bytes);
        }

        if size != 4 {
            return 0;
        }

        match offset {
            reg::MAGIC_VALUE => MMIO_MAGIC_VALUE as u64,
            reg::VERSION => MMIO_VERSION_MODERN as u64,
            reg::DEVICE_ID => self.shared.device_id as u64,
            reg::VENDOR_ID => self.device.vendor_id() as u64,
            reg::DEVICE_FEATURES => self
                .device
                .device_features()
                .bank(self.device_features_sel as usize) as u64,
            reg::DEVICE_FEATURES_SEL => self.device_features_sel as u64,
            reg::DRIVER_FEATURES => {
                self.driver_features.bank(self.driver_features_sel as usize) as u64
            }
            reg::DRIVER_FEATURES_SEL => self.driver_features_sel as u64,
            reg::QUEUE_SEL => self.queue_sel as u64,
            reg::QUEUE_NUM_MAX => self
                .queue(self.queue_sel)
                .map(|_| self.device.queue_max_size(self.queue_sel) as u64)
                .unwrap_or(0),
            reg::QUEUE_NUM => self
                .queue(self.queue_sel)
                .map(|q| q.size as u64)
                .unwrap_or(0),
            reg::QUEUE_READY => self
                .queue(self.queue_sel)
                .map(|q| q.ready as u64)
                .unwrap_or(0),
            reg::QUEUE_NOTIFY => 0,
            reg::INTERRUPT_STATUS => self.shared.interrupt.lock().status as u64,
            reg::INTERRUPT_ACK => 0,
            reg::STATUS => self.status().bits() as u64,
            reg::QUEUE_DESC_LOW => self
                .queue(self.queue_sel)
                .map(|q| q.desc & 0xffff_ffff)
                .unwrap_or(0),
            reg::QUEUE_DESC_HIGH => self
                .queue(self.queue_sel)
                .map(|q| q.desc >> 32)
                .unwrap_or(0),
            reg::QUEUE_DRIVER_LOW => self
                .queue(self.queue_sel)
                .map(|q| q.avail & 0xffff_ffff)
                .unwrap_or(0),
            reg::QUEUE_DRIVER_HIGH => self
                .queue(self.queue_sel)
                .map(|q| q.avail >> 32)
                .unwrap_or(0),
            reg::QUEUE_DEVICE_LOW => self
                .queue(self.queue_sel)
                .map(|q| q.used & 0xffff_ffff)
                .unwrap_or(0),
            reg::QUEUE_DEVICE_HIGH => self
                .queue(self.queue_sel)
                .map(|q| q.used >> 32)
                .unwrap_or(0),
            reg::SHM_SEL => self.shm_sel as u64,
            reg::SHM_LEN_LOW => self
                .shm_region()
                .map(|r| r.len & 0xffff_ffff)
                .unwrap_or(u32::MAX as u64),
            reg::SHM_LEN_HIGH => self
                .shm_region()
                .map(|r| r.len >> 32)
                .unwrap_or(u32::MAX as u64),
            reg::SHM_BASE_LOW => self
                .shm_region()
                .map(|r| r.base & 0xffff_ffff)
                .unwrap_or(u32::MAX as u64),
            reg::SHM_BASE_HIGH => self
                .shm_region()
                .map(|r| r.base >> 32)
                .unwrap_or(u32::MAX as u64),
            reg::CONFIG_GENERATION => self.shared.config_generation.load(Ordering::Acquire) as u64,
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u64, value: u64, size: usize) -> HvResult {
        if offset >= MMIO_CONFIG_SPACE {
            if size == 0 || size > 8 {
                return hv_result_err!(EINVAL, "invalid virtio config write size");
            }
            let mut bytes = [0u8; 8];
            for (i, byte) in bytes.iter_mut().enumerate().take(size) {
                *byte = (value >> (8 * i)) as u8;
            }
            self.device
                .write_config(offset - MMIO_CONFIG_SPACE, &bytes[..size]);
            return Ok(());
        }

        if size != 4 {
            return Ok(());
        }
        let value = value as u32;

        match offset {
            reg::DEVICE_FEATURES_SEL => self.device_features_sel = value,
            reg::DRIVER_FEATURES_SEL => self.driver_features_sel = value,
            reg::DRIVER_FEATURES => {
                if !self.status().contains(status::FEATURES_OK) {
                    self.driver_features
                        .set_bank(self.driver_features_sel as usize, value);
                }
            }
            reg::QUEUE_SEL => {
                self.queue_sel = if (value as usize) < self.queues.len() {
                    value as u16
                } else {
                    u16::MAX
                };
            }
            reg::QUEUE_NUM => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        let max = self.device.queue_max_size(queue.index);
                        if value > 0 && value <= max as u32 && (value as u16).is_power_of_two() {
                            queue.size = value as u16;
                        }
                    }
                }
            }
            reg::QUEUE_READY => {
                let config = if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    queue.ready = value == 1;
                    Some(*queue)
                } else {
                    None
                };
                if let Some(config) = config {
                    self.device.queue_ready(config)?;
                }
            }
            reg::QUEUE_NOTIFY => {
                let current = self.status();
                if self.activated
                    && current.contains(status::DRIVER_OK)
                    && !current.contains(status::FAILED)
                    && !current.contains(status::DEVICE_NEEDS_RESET)
                {
                    let queue = (value & 0xffff) as u16;
                    if self
                        .queues
                        .get(queue as usize)
                        .map(|q| q.ready)
                        .unwrap_or(false)
                    {
                        if let Err(err) = self.device.notify_queue(
                            queue,
                            NotifyData {
                                queue_index: queue,
                                raw: value,
                            },
                        ) {
                            self.shared.generation.fetch_add(1, Ordering::AcqRel);
                            *self.shared.status.lock() |= status::DEVICE_NEEDS_RESET;
                            return Err(err);
                        }
                    }
                }
            }
            reg::INTERRUPT_ACK => {
                let mut interrupt = self.shared.interrupt.lock();
                interrupt.status &= !value;
                if interrupt.status == 0 && interrupt.asserted {
                    interrupt.asserted = false;
                    self.shared
                        .irq_sink
                        .deassert_irq(self.shared.zone_id, self.shared.irq_id);
                }
            }
            reg::STATUS => self.handle_status_write(value as u8)?,
            reg::QUEUE_DESC_LOW => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        queue.desc = (queue.desc & 0xffff_ffff_0000_0000) | (value as u64);
                    }
                }
            }
            reg::QUEUE_DESC_HIGH => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        queue.desc = (queue.desc & 0xffff_ffff) | ((value as u64) << 32);
                    }
                }
            }
            reg::QUEUE_DRIVER_LOW => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        queue.avail = (queue.avail & 0xffff_ffff_0000_0000) | (value as u64);
                    }
                }
            }
            reg::QUEUE_DRIVER_HIGH => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        queue.avail = (queue.avail & 0xffff_ffff) | ((value as u64) << 32);
                    }
                }
            }
            reg::QUEUE_DEVICE_LOW => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        queue.used = (queue.used & 0xffff_ffff_0000_0000) | (value as u64);
                    }
                }
            }
            reg::QUEUE_DEVICE_HIGH => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        queue.used = (queue.used & 0xffff_ffff) | ((value as u64) << 32);
                    }
                }
            }
            reg::SHM_SEL => self.shm_sel = value as u8,
            reg::QUEUE_RESET
                if self.driver_features.contains(feature::RING_RESET)
                    && value & 1 != 0
                    && self.queue(self.queue_sel).is_some() =>
            {
                self.device.reset_queue(self.queue_sel)?;
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    queue.desc = 0;
                    queue.avail = 0;
                    queue.used = 0;
                    queue.ready = false;
                    let config = *queue;
                    self.device.queue_ready(config)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_status_write(&mut self, new_bits: u8) -> HvResult {
        if new_bits == 0 {
            self.reset();
            return Ok(());
        }

        let old = self.status();
        let mut next = DeviceStatus::from_bits(new_bits);

        if next.contains(status::FEATURES_OK) && !old.contains(status::FEATURES_OK) {
            let offered = self.device.device_features();
            let accepted = self.driver_features.intersect(&offered);
            if !self.driver_features.is_subset_of(&offered)
                || self.device.finalize_features(&accepted).is_err()
            {
                next.remove(status::FEATURES_OK);
            } else {
                self.driver_features = accepted;
            }
        }

        if next.contains(status::DRIVER_OK) && !self.activated {
            if !next.contains(status::FEATURES_OK) || next.contains(status::FAILED) {
                next.remove(status::DRIVER_OK);
            } else {
                let handle = self.new_handle();
                if let Err(err) = self.device.activate(handle, self.queues.clone()) {
                    self.activated = false;
                    next.remove(status::DRIVER_OK);
                    next.insert(status::FAILED);
                    *self.shared.status.lock() = next.bits();
                    self.device.set_status(next);
                    return Err(err);
                }
                self.activated = true;
            }
        } else if !next.contains(status::DRIVER_OK) && self.activated {
            self.device.reset();
            self.activated = false;
        }

        let mut bits = next.bits();
        {
            let mut current = self.shared.status.lock();
            if *current & status::DEVICE_NEEDS_RESET != 0 {
                bits |= status::DEVICE_NEEDS_RESET;
            }
            *current = bits;
        }
        self.device.set_status(DeviceStatus::from_bits(bits));
        Ok(())
    }

    pub fn reset(&mut self) {
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        self.device.reset();
        self.activated = false;
        self.device_features_sel = 0;
        self.driver_features_sel = 0;
        self.driver_features = FeatureSet::EMPTY;
        self.queue_sel = 0;
        self.shm_sel = 0;
        *self.shared.status.lock() = 0;
        let mut interrupt = self.shared.interrupt.lock();
        interrupt.status = 0;
        if interrupt.asserted {
            interrupt.asserted = false;
            self.shared
                .irq_sink
                .deassert_irq(self.shared.zone_id, self.shared.irq_id);
        }
        drop(interrupt);
        self.shared.config_generation.store(0, Ordering::Release);
        for queue in &mut self.queues {
            queue.size = 0;
            queue.desc = 0;
            queue.avail = 0;
            queue.used = 0;
            queue.ready = false;
        }
    }

    pub fn close(&mut self) {
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        self.device.close();
        self.activated = false;
        *self.shared.status.lock() = 0;
        let mut interrupt = self.shared.interrupt.lock();
        interrupt.status = 0;
        if interrupt.asserted {
            interrupt.asserted = false;
            self.shared
                .irq_sink
                .deassert_irq(self.shared.zone_id, self.shared.irq_id);
        }
    }
}
