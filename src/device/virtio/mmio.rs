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

use alloc::{boxed::Box, sync::Arc, vec, vec::Vec};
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
    zone_generation: u32,
    irq_id: u32,
    interrupt: Mutex<InterruptState>,
    ready_queues: Mutex<Vec<u64>>,
    queue_epochs: Mutex<Vec<u32>>,
    config_generation: AtomicU32,
    device_epoch: AtomicU32,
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

    fn zone_generation(&self) -> u32 {
        self.shared.zone_generation
    }

    fn device_epoch(&self) -> u32 {
        self.shared.device_epoch.load(Ordering::Acquire)
    }

    fn signal_used(&self, queue: u16, queue_epoch: u32) -> bool {
        let mut interrupt = self.shared.interrupt.lock();
        if self.shared.generation.load(Ordering::Acquire) != self.generation {
            return false;
        }
        let current = DeviceStatus::from_bits(*self.shared.status.lock());
        if !current.contains(status::DRIVER_OK) || current.contains(status::FAILED) {
            return false;
        }
        let ready = self.shared.ready_queues.lock();
        let ready = ready
            .get(queue as usize / 64)
            .map(|bits| bits & (1u64 << (queue as usize % 64)) != 0)
            .unwrap_or(false);
        if !ready {
            return false;
        }
        let epoch = self.shared.queue_epochs.lock();
        if epoch.get(queue as usize).copied() != Some(queue_epoch) {
            return false;
        }
        interrupt.status |= INT_VRING;
        if !interrupt.asserted {
            interrupt.asserted = true;
            self.shared
                .irq_sink
                .assert_irq(self.shared.zone_id, self.shared.irq_id);
        }
        true
    }

    fn notify_config_changed(&self) {
        let mut interrupt = self.shared.interrupt.lock();
        if self.shared.generation.load(Ordering::Acquire) != self.generation {
            return;
        }
        self.shared.config_generation.fetch_add(1, Ordering::AcqRel);
        interrupt.status |= INT_CONFIG;
        if !interrupt.asserted {
            interrupt.asserted = true;
            self.shared
                .irq_sink
                .assert_irq(self.shared.zone_id, self.shared.irq_id);
        }
    }

    fn signal_needs_reset(&self) {
        let mut interrupt = self.shared.interrupt.lock();
        if self.shared.generation.load(Ordering::Acquire) != self.generation {
            return;
        }
        *self.shared.status.lock() |= status::DEVICE_NEEDS_RESET;
        self.shared.config_generation.fetch_add(1, Ordering::AcqRel);
        interrupt.status |= INT_CONFIG;
        if !interrupt.asserted {
            interrupt.asserted = true;
            self.shared
                .irq_sink
                .assert_irq(self.shared.zone_id, self.shared.irq_id);
        }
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
        mut device: Box<dyn VirtioDevice>,
        zone_id: u32,
        zone_generation: u32,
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
        device.set_device_epoch(1);
        let shared = Arc::new(MmioSharedState {
            device_id,
            zone_id,
            zone_generation,
            irq_id,
            interrupt: Mutex::new(InterruptState {
                status: 0,
                asserted: false,
            }),
            ready_queues: Mutex::new(vec![0; (num_queues as usize).div_ceil(64)]),
            queue_epochs: Mutex::new(vec![0; num_queues as usize]),
            config_generation: AtomicU32::new(0),
            device_epoch: AtomicU32::new(1),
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

    fn features_accepted(&self) -> bool {
        self.status().contains(status::FEATURES_OK)
    }

    fn mark_needs_reset(&self) {
        let mut interrupt = self.shared.interrupt.lock();
        *self.shared.status.lock() |= status::DEVICE_NEEDS_RESET;
        self.shared.config_generation.fetch_add(1, Ordering::AcqRel);
        interrupt.status |= INT_CONFIG;
        if !interrupt.asserted {
            interrupt.asserted = true;
            self.shared
                .irq_sink
                .assert_irq(self.shared.zone_id, self.shared.irq_id);
        }
    }

    fn offered_features(&self) -> FeatureSet {
        let mut features = self.device.device_features();
        // The transport does not implement the SUSPEND state machine yet.
        features.remove(feature::SUSPEND);
        features
    }

    fn queue(&self, index: u16) -> Option<&QueueConfig> {
        self.queues.get(index as usize)
    }

    fn shm_region(&self) -> Option<ShmRegion> {
        self.device.shm_region(self.shm_sel)
    }

    fn new_handle(&self) -> Arc<dyn VirtioTransportHandle> {
        let _interrupt = self.shared.interrupt.lock();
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
                .offered_features()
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
            reg::QUEUE_NUM if self.features_accepted() => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        let max = self.device.queue_max_size(queue.index);
                        if value > 0 && value <= max as u32 && (value as u16).is_power_of_two() {
                            queue.size = value as u16;
                        }
                    }
                }
            }
            reg::QUEUE_READY if self.features_accepted() => {
                let (config, previous_ready, previous_epoch) =
                    if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                        let previous_ready = queue.ready;
                        let previous_epoch = queue.epoch;
                        let ready = value == 1;
                        if ready != previous_ready {
                            queue.epoch = queue.epoch.wrapping_add(1);
                        }
                        queue.ready = ready;
                        (Some(*queue), previous_ready, previous_epoch)
                    } else {
                        (None, false, 0)
                    };
                if let Some(config) = config {
                    {
                        let _interrupt = self.shared.interrupt.lock();
                        let word = config.index as usize / 64;
                        if let Some(bits) = self.shared.ready_queues.lock().get_mut(word) {
                            if config.ready {
                                *bits |= 1u64 << (config.index as usize % 64);
                            } else {
                                *bits &= !(1u64 << (config.index as usize % 64));
                            }
                        }
                        if let Some(epoch) = self
                            .shared
                            .queue_epochs
                            .lock()
                            .get_mut(config.index as usize)
                        {
                            *epoch = config.epoch;
                        }
                    }
                    if let Err(err) = self.device.queue_ready(config) {
                        if let Some(queue) = self.queues.get_mut(config.index as usize) {
                            queue.ready = previous_ready;
                            queue.epoch = previous_epoch;
                        }
                        let _interrupt = self.shared.interrupt.lock();
                        let word = config.index as usize / 64;
                        if let Some(bits) = self.shared.ready_queues.lock().get_mut(word) {
                            if previous_ready {
                                *bits |= 1u64 << (config.index as usize % 64);
                            } else {
                                *bits &= !(1u64 << (config.index as usize % 64));
                            }
                        }
                        if let Some(epoch) = self
                            .shared
                            .queue_epochs
                            .lock()
                            .get_mut(config.index as usize)
                        {
                            *epoch = previous_epoch;
                        }
                        return Err(err);
                    }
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
                    if let Some(config) = self.queues.get(queue as usize).copied() {
                        if config.ready {
                            if let Err(err) = self.device.notify_queue(
                                queue,
                                NotifyData {
                                    queue_index: queue,
                                    queue_epoch: config.epoch,
                                    raw: value,
                                },
                            ) {
                                {
                                    let _interrupt = self.shared.interrupt.lock();
                                    self.shared.generation.fetch_add(1, Ordering::AcqRel);
                                    *self.shared.status.lock() |= status::DEVICE_NEEDS_RESET;
                                }
                                return Err(err);
                            }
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
            reg::QUEUE_DESC_LOW if self.features_accepted() => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        queue.desc = (queue.desc & 0xffff_ffff_0000_0000) | (value as u64);
                    }
                }
            }
            reg::QUEUE_DESC_HIGH if self.features_accepted() => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        queue.desc = (queue.desc & 0xffff_ffff) | ((value as u64) << 32);
                    }
                }
            }
            reg::QUEUE_DRIVER_LOW if self.features_accepted() => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        queue.avail = (queue.avail & 0xffff_ffff_0000_0000) | (value as u64);
                    }
                }
            }
            reg::QUEUE_DRIVER_HIGH if self.features_accepted() => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        queue.avail = (queue.avail & 0xffff_ffff) | ((value as u64) << 32);
                    }
                }
            }
            reg::QUEUE_DEVICE_LOW if self.features_accepted() => {
                if let Some(queue) = self.queues.get_mut(self.queue_sel as usize) {
                    if !queue.ready {
                        queue.used = (queue.used & 0xffff_ffff_0000_0000) | (value as u64);
                    }
                }
            }
            reg::QUEUE_DEVICE_HIGH if self.features_accepted() => {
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
                let queue_index = self.queue_sel;
                let previous_epoch = self
                    .queues
                    .get(queue_index as usize)
                    .map(|queue| queue.epoch)
                    .unwrap_or(0);
                let epoch = previous_epoch.wrapping_add(1);
                {
                    let _interrupt = self.shared.interrupt.lock();
                    let word = queue_index as usize / 64;
                    if let Some(bits) = self.shared.ready_queues.lock().get_mut(word) {
                        *bits &= !(1u64 << (queue_index as usize % 64));
                    }
                    if let Some(current) = self
                        .shared
                        .queue_epochs
                        .lock()
                        .get_mut(queue_index as usize)
                    {
                        *current = epoch;
                    }
                }
                if let Some(queue) = self.queues.get_mut(queue_index as usize) {
                    queue.ready = false;
                    queue.epoch = epoch;
                }
                if let Err(err) = self.device.reset_queue(queue_index) {
                    self.mark_needs_reset();
                    return Err(err);
                }
                let config = if let Some(queue) = self.queues.get_mut(queue_index as usize) {
                    queue.desc = 0;
                    queue.avail = 0;
                    queue.used = 0;
                    Some(*queue)
                } else {
                    None
                };
                if let Some(config) = config {
                    if let Err(err) = self.device.queue_ready(config) {
                        self.mark_needs_reset();
                        return Err(err);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_status_write(&mut self, new_bits: u8) -> HvResult {
        if new_bits == 0 {
            self.reset()?;
            return Ok(());
        }

        let old = self.status();
        let mut next = DeviceStatus::from_bits(new_bits);

        if next.contains(status::FEATURES_OK) && !old.contains(status::FEATURES_OK) {
            let offered = self.offered_features();
            let accepted = self.driver_features.intersect(&offered);
            if !self.driver_features.is_subset_of(&offered)
                || self.device.finalize_features(&accepted).is_err()
            {
                next.remove(status::FEATURES_OK);
            } else {
                self.driver_features = accepted;
            }
        }

        // The transport does not implement suspend yet and does not expose
        // VIRTIO_F_SUSPEND, so a guest cannot validly set this bit.
        next.remove(status::SUSPEND);
        if next.bits() == 0 {
            self.reset()?;
            return Ok(());
        }

        if next.contains(status::FAILED) && self.activated {
            let epoch;
            {
                let _interrupt = self.shared.interrupt.lock();
                self.shared.generation.fetch_add(1, Ordering::AcqRel);
                epoch = self
                    .shared
                    .device_epoch
                    .fetch_add(1, Ordering::AcqRel)
                    .wrapping_add(1);
            }
            self.device.set_device_epoch(epoch);
            self.activated = false;
            if let Err(err) = self.device.reset() {
                let _interrupt = self.shared.interrupt.lock();
                *self.shared.status.lock() = next.bits();
                self.device.set_status(next);
                return Err(err);
            }
        }

        if next.contains(status::DRIVER_OK) && !self.activated {
            if !next.contains(status::FEATURES_OK) || next.contains(status::FAILED) {
                next.remove(status::DRIVER_OK);
            } else {
                // Publish DRIVER_OK before handing the handle to the backend.
                // A backend may complete synchronously inside activate(); those
                // completions are legal once the guest has written DRIVER_OK.
                {
                    let _interrupt = self.shared.interrupt.lock();
                    let mut current = self.shared.status.lock();
                    let mut bits = next.bits();
                    if *current & status::DEVICE_NEEDS_RESET != 0 {
                        bits |= status::DEVICE_NEEDS_RESET;
                    }
                    *current = bits;
                }
                let handle = self.new_handle();
                if let Err(err) = self.device.activate(handle, self.queues.clone()) {
                    {
                        let _interrupt = self.shared.interrupt.lock();
                        self.shared.generation.fetch_add(1, Ordering::AcqRel);
                    }
                    self.activated = false;
                    next.remove(status::DRIVER_OK);
                    next.insert(status::FAILED);
                    {
                        let _interrupt = self.shared.interrupt.lock();
                        *self.shared.status.lock() = next.bits();
                    }
                    self.device.set_status(next);
                    return Err(err);
                }
                self.activated = true;
            }
        } else if !next.contains(status::DRIVER_OK) && self.activated {
            let epoch;
            {
                let _interrupt = self.shared.interrupt.lock();
                self.shared.generation.fetch_add(1, Ordering::AcqRel);
                epoch = self
                    .shared
                    .device_epoch
                    .fetch_add(1, Ordering::AcqRel)
                    .wrapping_add(1);
            }
            self.device.set_device_epoch(epoch);
            self.activated = false;
            if let Err(err) = self.device.reset() {
                let mut failed = next;
                failed.insert(status::FAILED);
                let _interrupt = self.shared.interrupt.lock();
                *self.shared.status.lock() = failed.bits();
                self.device.set_status(failed);
                return Err(err);
            }
        }

        let mut bits = next.bits();
        {
            let _interrupt = self.shared.interrupt.lock();
            let mut current = self.shared.status.lock();
            if *current & status::DEVICE_NEEDS_RESET != 0 {
                bits |= status::DEVICE_NEEDS_RESET;
            }
            *current = bits;
        }
        self.device.set_status(DeviceStatus::from_bits(bits));
        Ok(())
    }

    pub fn reset(&mut self) -> HvResult {
        let device_epoch;
        {
            let mut interrupt = self.shared.interrupt.lock();
            self.shared.generation.fetch_add(1, Ordering::AcqRel);
            device_epoch = self
                .shared
                .device_epoch
                .fetch_add(1, Ordering::AcqRel)
                .wrapping_add(1);
            for word in self.shared.ready_queues.lock().iter_mut() {
                *word = 0;
            }
            for epoch in self.shared.queue_epochs.lock().iter_mut() {
                *epoch = 0;
            }
            self.shared.config_generation.store(0, Ordering::Release);
            interrupt.status = 0;
            if interrupt.asserted {
                interrupt.asserted = false;
                self.shared
                    .irq_sink
                    .deassert_irq(self.shared.zone_id, self.shared.irq_id);
            }
        }
        self.activated = false;
        self.device_features_sel = 0;
        self.driver_features_sel = 0;
        self.driver_features = FeatureSet::EMPTY;
        self.queue_sel = 0;
        self.shm_sel = 0;
        for queue in &mut self.queues {
            queue.size = 0;
            queue.desc = 0;
            queue.avail = 0;
            queue.used = 0;
            queue.ready = false;
            queue.epoch = 0;
        }
        self.device.set_device_epoch(device_epoch);
        let result = self.device.reset();
        *self.shared.status.lock() = if result.is_ok() { 0 } else { status::FAILED };
        result
    }

    pub fn close(&mut self) -> HvResult {
        {
            let mut interrupt = self.shared.interrupt.lock();
            self.shared.generation.fetch_add(1, Ordering::AcqRel);
            self.shared.device_epoch.fetch_add(1, Ordering::AcqRel);
            for word in self.shared.ready_queues.lock().iter_mut() {
                *word = 0;
            }
            for epoch in self.shared.queue_epochs.lock().iter_mut() {
                *epoch = 0;
            }
            self.shared.config_generation.store(0, Ordering::Release);
            interrupt.status = 0;
            if interrupt.asserted {
                interrupt.asserted = false;
                self.shared
                    .irq_sink
                    .deassert_irq(self.shared.zone_id, self.shared.irq_id);
            }
        }
        self.activated = false;
        let result = self.device.close();
        *self.shared.status.lock() = if result.is_ok() { 0 } else { status::FAILED };
        result
    }
}
