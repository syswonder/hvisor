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

//! VirtIO v1.4 PCI Modern transport state machine (Section 4.1.4.3).
//!
//! Wraps any `VirtioDevice` so the exact same device implementations (`blk`,
//! `net`, `console`, `rng`, `scmi`, `gpu`) run unmodified over both MMIO and PCI.

use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;

use crate::queue::VirtQueue;
use crate::spec::{feature, DeviceStatus, FeatureSet, NotifyData, QueueConfig, VirtioError};
use crate::transport::{VirtioDevice, VirtioTransportHandle};
use crate::zone::{GuestMemory, ZoneInstance};

pub const VIRTIO_MSI_NO_VECTOR: u16 = 0xffff;
pub const PCI_ISR_QUEUE: u8 = 1 << 0;
pub const PCI_ISR_CONFIG: u8 = 1 << 1;

/// Byte offsets inside `struct virtio_pci_common_cfg` (VirtIO v1.4 Section 4.1.4.3).
pub mod common_cfg {
    pub const DEVICE_FEATURE_SELECT: u64 = 0x00;
    pub const DEVICE_FEATURE: u64 = 0x04;
    pub const DRIVER_FEATURE_SELECT: u64 = 0x08;
    pub const DRIVER_FEATURE: u64 = 0x0c;
    pub const CONFIG_MSIX_VECTOR: u64 = 0x10;
    pub const NUM_QUEUES: u64 = 0x12;
    pub const DEVICE_STATUS: u64 = 0x14;
    pub const CONFIG_GENERATION: u64 = 0x15;
    pub const QUEUE_SELECT: u64 = 0x16;
    pub const QUEUE_SIZE: u64 = 0x18;
    pub const QUEUE_MSIX_VECTOR: u64 = 0x1a;
    pub const QUEUE_ENABLE: u64 = 0x1c;
    pub const QUEUE_NOTIFY_OFF: u64 = 0x1e;
    pub const QUEUE_DESC_LO: u64 = 0x20;
    pub const QUEUE_DESC_HI: u64 = 0x24;
    pub const QUEUE_DRIVER_LO: u64 = 0x28;
    pub const QUEUE_DRIVER_HI: u64 = 0x2c;
    pub const QUEUE_DEVICE_LO: u64 = 0x30;
    pub const QUEUE_DEVICE_HI: u64 = 0x34;
    pub const QUEUE_NOTIF_CONFIG_DATA: u64 = 0x38;
    pub const QUEUE_RESET: u64 = 0x3a;
    pub const ADMIN_QUEUE_INDEX: u64 = 0x3c;
    pub const ADMIN_QUEUE_NUM: u64 = 0x3e;
}

/// Platform PCI interrupt delivery sink (MSI-X vector or legacy INTx fallback).
pub trait PciIrqSink: Send + Sync {
    fn signal_msix(&self, inst: ZoneInstance, dev_id: u32, vector: u16);
    fn signal_intx(&self, _inst: ZoneInstance, _dev_id: u32) {}
}

struct PciSharedState {
    inst: ZoneInstance,
    dev_id: u32,
    status: AtomicU8,
    config_generation: AtomicU8,
    isr_status: AtomicU8,
    config_msix_vector: AtomicU16,
    queue_msix_vectors: Vec<AtomicU16>,
    irq_sink: Arc<dyn PciIrqSink>,
    mem: Arc<dyn GuestMemory>,
}

impl VirtioTransportHandle for PciSharedState {
    fn zone_instance(&self) -> ZoneInstance {
        self.inst
    }

    fn device_instance_id(&self) -> u32 {
        self.dev_id
    }

    fn signal_used(&self, queue_index: u16) {
        let vec = self
            .queue_msix_vectors
            .get(queue_index as usize)
            .map(|v| v.load(Ordering::Acquire))
            .unwrap_or(VIRTIO_MSI_NO_VECTOR);
        if vec != VIRTIO_MSI_NO_VECTOR {
            self.irq_sink.signal_msix(self.inst, self.dev_id, vec);
        } else {
            self.isr_status.fetch_or(PCI_ISR_QUEUE, Ordering::Release);
            self.irq_sink.signal_intx(self.inst, self.dev_id);
        }
    }

    fn notify_config_changed(&self) {
        self.config_generation.fetch_add(1, Ordering::AcqRel);
        let vec = self.config_msix_vector.load(Ordering::Acquire);
        if vec != VIRTIO_MSI_NO_VECTOR {
            self.irq_sink.signal_msix(self.inst, self.dev_id, vec);
        } else {
            self.isr_status.fetch_or(PCI_ISR_CONFIG, Ordering::Release);
            self.irq_sink.signal_intx(self.inst, self.dev_id);
        }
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

/// Complete VirtIO v1.4 PCI Modern transport wrapping any `VirtioDevice`.
pub struct PciTransport {
    device: Box<dyn VirtioDevice>,
    shared: Arc<PciSharedState>,
    device_feature_select: u32,
    driver_feature_select: u32,
    driver_features: FeatureSet,
    queue_select: u16,
    queues: Vec<QueueConfig>,
    activated: bool,
    _notify_count: AtomicU32,
}

impl PciTransport {
    pub fn new(
        device: Box<dyn VirtioDevice>,
        inst: ZoneInstance,
        dev_id: u32,
        irq_sink: Arc<dyn PciIrqSink>,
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
        let queue_msix_vectors = (0..num_queues)
            .map(|_| AtomicU16::new(VIRTIO_MSI_NO_VECTOR))
            .collect();
        let shared = Arc::new(PciSharedState {
            inst,
            dev_id,
            status: AtomicU8::new(0),
            config_generation: AtomicU8::new(0),
            isr_status: AtomicU8::new(0),
            config_msix_vector: AtomicU16::new(VIRTIO_MSI_NO_VECTOR),
            queue_msix_vectors,
            irq_sink,
            mem,
        });
        Self {
            device,
            shared,
            device_feature_select: 0,
            driver_feature_select: 0,
            driver_features: FeatureSet::EMPTY,
            queue_select: 0,
            queues,
            activated: false,
            _notify_count: AtomicU32::new(0),
        }
    }

    pub fn status(&self) -> DeviceStatus {
        DeviceStatus::from_bits(self.shared.status.load(Ordering::Acquire))
    }

    pub fn config_generation(&self) -> u8 {
        self.shared.config_generation.load(Ordering::Acquire)
    }

    pub fn read_isr(&self) -> u8 {
        self.shared.isr_status.swap(0, Ordering::AcqRel)
    }

    pub fn read_device_cfg(&self, offset: u64, data: &mut [u8]) {
        self.device.read_config(offset, data);
    }

    pub fn write_device_cfg(&mut self, offset: u64, data: &[u8]) {
        self.device.write_config(offset, data);
    }

    pub fn read_common_cfg(&self, offset: u64) -> u64 {
        let qidx = self.queue_select as usize;
        match offset {
            common_cfg::DEVICE_FEATURE_SELECT => self.device_feature_select as u64,
            common_cfg::DEVICE_FEATURE => self
                .device
                .device_features()
                .bank(self.device_feature_select) as u64,
            common_cfg::DRIVER_FEATURE_SELECT => self.driver_feature_select as u64,
            common_cfg::DRIVER_FEATURE => {
                self.driver_features.bank(self.driver_feature_select) as u64
            }
            common_cfg::CONFIG_MSIX_VECTOR => {
                self.shared.config_msix_vector.load(Ordering::Acquire) as u64
            }
            common_cfg::NUM_QUEUES => self.queues.len() as u64,
            common_cfg::DEVICE_STATUS => self.shared.status.load(Ordering::Acquire) as u64,
            common_cfg::CONFIG_GENERATION => {
                self.shared.config_generation.load(Ordering::Acquire) as u64
            }
            common_cfg::QUEUE_SELECT => self.queue_select as u64,
            common_cfg::QUEUE_SIZE => self.queues.get(qidx).map(|q| q.size as u64).unwrap_or(0),
            common_cfg::QUEUE_MSIX_VECTOR => self
                .shared
                .queue_msix_vectors
                .get(qidx)
                .map(|v| v.load(Ordering::Acquire) as u64)
                .unwrap_or(VIRTIO_MSI_NO_VECTOR as u64),
            common_cfg::QUEUE_ENABLE => self
                .queues
                .get(qidx)
                .map(|q| u64::from(q.ready))
                .unwrap_or(0),
            common_cfg::QUEUE_NOTIFY_OFF => self.queue_select as u64,
            common_cfg::QUEUE_DESC_LO => self
                .queues
                .get(qidx)
                .map(|q| q.desc_gpa & 0xffff_ffff)
                .unwrap_or(0),
            common_cfg::QUEUE_DESC_HI => {
                self.queues.get(qidx).map(|q| q.desc_gpa >> 32).unwrap_or(0)
            }
            common_cfg::QUEUE_DRIVER_LO => self
                .queues
                .get(qidx)
                .map(|q| q.avail_gpa & 0xffff_ffff)
                .unwrap_or(0),
            common_cfg::QUEUE_DRIVER_HI => self
                .queues
                .get(qidx)
                .map(|q| q.avail_gpa >> 32)
                .unwrap_or(0),
            common_cfg::QUEUE_DEVICE_LO => self
                .queues
                .get(qidx)
                .map(|q| q.used_gpa & 0xffff_ffff)
                .unwrap_or(0),
            common_cfg::QUEUE_DEVICE_HI => {
                self.queues.get(qidx).map(|q| q.used_gpa >> 32).unwrap_or(0)
            }
            common_cfg::QUEUE_NOTIF_CONFIG_DATA => self.queue_select as u64,
            common_cfg::QUEUE_RESET
            | common_cfg::ADMIN_QUEUE_INDEX
            | common_cfg::ADMIN_QUEUE_NUM => 0,
            _ => 0,
        }
    }

    pub fn write_common_cfg(&mut self, offset: u64, value: u64) -> Result<(), VirtioError> {
        let qidx = self.queue_select as usize;
        match offset {
            common_cfg::DEVICE_FEATURE_SELECT => self.device_feature_select = value as u32,
            common_cfg::DRIVER_FEATURE_SELECT => self.driver_feature_select = value as u32,
            common_cfg::DRIVER_FEATURE => {
                if !self.status().contains(DeviceStatus::FEATURES_OK) {
                    self.driver_features
                        .set_bank(self.driver_feature_select, value as u32);
                }
            }
            common_cfg::CONFIG_MSIX_VECTOR => {
                self.shared
                    .config_msix_vector
                    .store(value as u16, Ordering::Release);
            }
            common_cfg::DEVICE_STATUS => self.handle_status_write(value as u8)?,
            common_cfg::QUEUE_SELECT => self.queue_select = value as u16,
            common_cfg::QUEUE_SIZE => {
                if let Some(q) = self.queues.get_mut(qidx) {
                    let max = self.device.queue_max_size(q.index);
                    let sz = value as u16;
                    if sz > 0 && sz <= max && sz.is_power_of_two() {
                        q.size = sz;
                    }
                }
            }
            common_cfg::QUEUE_MSIX_VECTOR => {
                if let Some(slot) = self.shared.queue_msix_vectors.get(qidx) {
                    slot.store(value as u16, Ordering::Release);
                }
            }
            common_cfg::QUEUE_ENABLE => {
                if let Some(q) = self.queues.get_mut(qidx) {
                    q.ready = (value as u16) == 1;
                }
            }
            common_cfg::QUEUE_DESC_LO => {
                if let Some(q) = self.queues.get_mut(qidx) {
                    q.desc_gpa = (q.desc_gpa & !0xffff_ffff) | (value & 0xffff_ffff);
                }
            }
            common_cfg::QUEUE_DESC_HI => {
                if let Some(q) = self.queues.get_mut(qidx) {
                    q.desc_gpa = (q.desc_gpa & 0xffff_ffff) | ((value & 0xffff_ffff) << 32);
                }
            }
            common_cfg::QUEUE_DRIVER_LO => {
                if let Some(q) = self.queues.get_mut(qidx) {
                    q.avail_gpa = (q.avail_gpa & !0xffff_ffff) | (value & 0xffff_ffff);
                }
            }
            common_cfg::QUEUE_DRIVER_HI => {
                if let Some(q) = self.queues.get_mut(qidx) {
                    q.avail_gpa = (q.avail_gpa & 0xffff_ffff) | ((value & 0xffff_ffff) << 32);
                }
            }
            common_cfg::QUEUE_DEVICE_LO => {
                if let Some(q) = self.queues.get_mut(qidx) {
                    q.used_gpa = (q.used_gpa & !0xffff_ffff) | (value & 0xffff_ffff);
                }
            }
            common_cfg::QUEUE_DEVICE_HI => {
                if let Some(q) = self.queues.get_mut(qidx) {
                    q.used_gpa = (q.used_gpa & 0xffff_ffff) | ((value & 0xffff_ffff) << 32);
                }
            }
            common_cfg::QUEUE_RESET => {
                if (value as u16) == 1 && self.driver_features.contains(feature::RING_RESET) {
                    if let Some(q) = self.queues.get_mut(qidx) {
                        self.device.reset_queue(self.queue_select)?;
                        q.ready = false;
                        q.desc_gpa = 0;
                        q.avail_gpa = 0;
                        q.used_gpa = 0;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn notify_queue(&mut self, queue_index: u16, raw: u32) -> Result<(), VirtioError> {
        if !self.activated || self.status().contains(DeviceStatus::DEVICE_NEEDS_RESET) {
            return Ok(());
        }
        let data = NotifyData { queue_index, raw };
        if let Err(err) = self.device.notify_queue(queue_index, data) {
            if matches!(
                err,
                VirtioError::InvalidDescriptor(_) | VirtioError::OutOfBoundsDma { .. }
            ) {
                self.shared.signal_needs_reset();
            }
            return Err(err);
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
            let handle = Arc::clone(&self.shared) as Arc<dyn VirtioTransportHandle>;
            self.device.activate(handle, vqs)?;
            self.activated = true;
        }
        Ok(())
    }

    pub fn reset(&mut self) {
        self.device.reset();
        self.activated = false;
        self.device_feature_select = 0;
        self.driver_feature_select = 0;
        self.driver_features = FeatureSet::EMPTY;
        self.queue_select = 0;
        self.shared.status.store(0, Ordering::Release);
        self.shared.isr_status.store(0, Ordering::Release);
        self.shared.config_generation.store(0, Ordering::Release);
        self.shared
            .config_msix_vector
            .store(VIRTIO_MSI_NO_VECTOR, Ordering::Release);
        for v in &self.shared.queue_msix_vectors {
            v.store(VIRTIO_MSI_NO_VECTOR, Ordering::Release);
        }
        for q in &mut self.queues {
            q.size = self.device.queue_max_size(q.index);
            q.desc_gpa = 0;
            q.avail_gpa = 0;
            q.used_gpa = 0;
            q.ready = false;
        }
    }

    pub fn close(&mut self) {
        self.device.close();
        self.activated = false;
        self.shared.status.store(0, Ordering::Release);
    }
}
