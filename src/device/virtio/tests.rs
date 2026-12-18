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

//! Host-independent transport tests. These run through hvisor's bare-metal
//! test harness (make test) and do not require a VirtIO guest or a daemon.

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU32, Ordering};

use hvisor_abi::virtio::backend::{
    self as abi_backend, VirtioBackendTarget, VirtioBackendZoneInstance,
};
use hvisor_abi::virtio::mmio::{
    reg, INT_CONFIG, INT_VRING, MMIO_CONFIG_SPACE, MMIO_MAGIC_VALUE, MMIO_VERSION_MODERN,
};
use hvisor_abi::virtio::spec::{feature, status};

use crate::error::HvResult;

use super::backend::{
    msg_ack, msg_activate, msg_completion, msg_completion_ack, msg_config_changed, msg_config_read,
    msg_config_write, msg_config_write_ack, msg_features_accepted, msg_get_descriptor,
    msg_queue_config, msg_queue_notify, msg_queue_reset,
};
use super::mmio::MmioTransport;
use super::spec::{DeviceStatus, FeatureSet, NotifyData, QueueConfig};
use super::transport::{IrqSink, VirtioDevice, VirtioTransportHandle};

struct MockIrq {
    asserts: AtomicU32,
    deasserts: AtomicU32,
}

impl MockIrq {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            asserts: AtomicU32::new(0),
            deasserts: AtomicU32::new(0),
        })
    }
}

impl IrqSink for MockIrq {
    fn assert_irq(&self, _zone_id: u32, _irq_id: u32) {
        self.asserts.fetch_add(1, Ordering::AcqRel);
    }

    fn deassert_irq(&self, _zone_id: u32, _irq_id: u32) {
        self.deasserts.fetch_add(1, Ordering::AcqRel);
    }
}

struct MockState {
    features: FeatureSet,
    config: [u8; 8],
    queues: Vec<QueueConfig>,
    status: DeviceStatus,
    activated: bool,
    finalized: bool,
    reset_count: u32,
    reset_queue_count: u32,
    device_epoch: u32,
    fail_reset: bool,
    fail_queue_ready: bool,
    fail_activate: bool,
    notify_count: u32,
    handle: Option<Arc<dyn VirtioTransportHandle>>,
}

struct MockDevice {
    shared: Arc<spin::Mutex<MockState>>,
    num_queues: u16,
    max_queue_size: u16,
    signal_on_activate: bool,
}

impl MockDevice {
    fn new(features: FeatureSet) -> (Self, Arc<spin::Mutex<MockState>>) {
        Self::new_with_activate_signal(features, false)
    }

    fn new_with_activate_signal(
        features: FeatureSet,
        signal_on_activate: bool,
    ) -> (Self, Arc<spin::Mutex<MockState>>) {
        Self::new_with_queues(features, signal_on_activate, 2)
    }

    fn new_with_queues(
        features: FeatureSet,
        signal_on_activate: bool,
        num_queues: u16,
    ) -> (Self, Arc<spin::Mutex<MockState>>) {
        let shared = Arc::new(spin::Mutex::new(MockState {
            features,
            config: [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88],
            queues: Vec::new(),
            status: DeviceStatus::EMPTY,
            activated: false,
            finalized: false,
            reset_count: 0,
            reset_queue_count: 0,
            device_epoch: 0,
            fail_reset: false,
            fail_queue_ready: false,
            fail_activate: false,
            notify_count: 0,
            handle: None,
        }));
        (
            Self {
                shared: shared.clone(),
                num_queues,
                max_queue_size: 16,
                signal_on_activate,
            },
            shared,
        )
    }
}

impl VirtioDevice for MockDevice {
    fn device_id(&self) -> u32 {
        2
    }

    fn num_queues(&self) -> u16 {
        self.num_queues
    }

    fn queue_max_size(&self, _queue: u16) -> u16 {
        self.max_queue_size
    }

    fn device_features(&self) -> FeatureSet {
        self.shared.lock().features
    }

    fn read_config(&self, offset: u64, out: &mut [u8]) {
        let state = self.shared.lock();
        for (i, dst) in out.iter_mut().enumerate() {
            *dst = state.config.get(offset as usize + i).copied().unwrap_or(0);
        }
    }

    fn write_config(&mut self, offset: u64, data: &[u8]) {
        let mut state = self.shared.lock();
        for (i, src) in data.iter().enumerate() {
            if let Some(dst) = state.config.get_mut(offset as usize + i) {
                *dst = *src;
            }
        }
    }

    fn set_status(&mut self, status: DeviceStatus) {
        self.shared.lock().status = status;
    }

    fn set_device_epoch(&mut self, epoch: u32) {
        self.shared.lock().device_epoch = epoch;
    }

    fn finalize_features(&mut self, _features: &FeatureSet) -> HvResult {
        self.shared.lock().finalized = true;
        Ok(())
    }

    fn activate(
        &mut self,
        handle: Arc<dyn VirtioTransportHandle>,
        queues: Vec<QueueConfig>,
    ) -> HvResult {
        let epoch = queues.first().map(|queue| queue.epoch).unwrap_or(0);
        let mut state = self.shared.lock();
        state.activated = true;
        state.queues = queues;
        state.handle = Some(handle.clone());
        let fail = state.fail_activate;
        drop(state);
        if fail {
            return Err(hv_err!(EIO));
        }
        if self.signal_on_activate {
            handle.signal_used(0, epoch);
        }
        Ok(())
    }

    fn notify_queue(&mut self, _queue: u16, _data: NotifyData) -> HvResult {
        self.shared.lock().notify_count += 1;
        Ok(())
    }

    fn queue_ready(&mut self, config: QueueConfig) -> HvResult {
        let mut state = self.shared.lock();
        if state.fail_queue_ready {
            return Err(hv_err!(EIO));
        }
        if let Some(queue) = state.queues.get_mut(config.index as usize) {
            *queue = config;
        }
        Ok(())
    }

    fn reset_queue(&mut self, _queue: u16) -> HvResult {
        self.shared.lock().reset_queue_count += 1;
        Ok(())
    }

    fn reset(&mut self) -> HvResult {
        let mut state = self.shared.lock();
        state.reset_count += 1;
        state.activated = false;
        state.finalized = false;
        state.status = DeviceStatus::EMPTY;
        state.handle = None;
        if state.fail_reset {
            return Err(hv_err!(EIO));
        }
        Ok(())
    }
}

fn features() -> FeatureSet {
    let mut features = FeatureSet::EMPTY;
    features.insert(feature::VERSION_1);
    features.insert(feature::RING_EVENT_IDX);
    features
}

fn make_transport() -> (MmioTransport, Arc<spin::Mutex<MockState>>, Arc<MockIrq>) {
    make_transport_with_features(features(), false)
}

fn make_transport_with_features(
    features: FeatureSet,
    signal_on_activate: bool,
) -> (MmioTransport, Arc<spin::Mutex<MockState>>, Arc<MockIrq>) {
    let (device, state) = MockDevice::new_with_activate_signal(features, signal_on_activate);
    let irq = MockIrq::new();
    let sink: Arc<dyn IrqSink> = irq.clone();
    let transport = MmioTransport::new(Box::new(device), 1, 0, 0x42, sink);
    (transport, state, irq)
}

fn make_transport_with_activate_signal(
    signal_on_activate: bool,
) -> (MmioTransport, Arc<spin::Mutex<MockState>>, Arc<MockIrq>) {
    make_transport_with_features(features(), signal_on_activate)
}

fn negotiate_version_1(transport: &mut MmioTransport) {
    transport.write(reg::DRIVER_FEATURES_SEL, 1, 4).unwrap();
    transport.write(reg::DRIVER_FEATURES, 1, 4).unwrap();
    transport
        .write(reg::STATUS, status::ACKNOWLEDGE as u64, 4)
        .unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER) as u64,
            4,
        )
        .unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK) as u64,
            4,
        )
        .unwrap();
}

#[test_case]
fn virtio_mmio_identifies_device() {
    let (transport, _state, _irq) = make_transport();
    assert_eq!(transport.read(reg::MAGIC_VALUE, 4), MMIO_MAGIC_VALUE as u64);
    assert_eq!(transport.read(reg::VERSION, 4), MMIO_VERSION_MODERN as u64);
    assert_eq!(transport.read(reg::DEVICE_ID, 4), 2);
    assert_eq!(transport.read(reg::VENDOR_ID, 4), 0x4856_4953);
    assert_eq!(transport.read(reg::QUEUE_NUM_MAX, 4), 16);
}

#[test_case]
fn virtio_mmio_feature_negotiation() {
    let (mut transport, state, _irq) = make_transport();
    negotiate_version_1(&mut transport);
    assert!(transport.status().contains(status::FEATURES_OK));
    assert_eq!(
        transport.read(reg::STATUS, 4) & status::FEATURES_OK as u64,
        status::FEATURES_OK as u64
    );
    assert!(state.lock().finalized);
}

#[test_case]
fn virtio_mmio_rejects_unsupported_feature() {
    let (mut transport, state, _irq) = make_transport();
    transport.write(reg::DRIVER_FEATURES_SEL, 0, 4).unwrap();
    transport.write(reg::DRIVER_FEATURES, 1, 4).unwrap();
    transport
        .write(reg::STATUS, status::ACKNOWLEDGE as u64, 4)
        .unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER) as u64,
            4,
        )
        .unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK) as u64,
            4,
        )
        .unwrap();
    assert!(!transport.status().contains(status::FEATURES_OK));
    assert!(!state.lock().finalized);
}

#[test_case]
fn virtio_mmio_queue_config_and_notify() {
    let (mut transport, state, _irq) = make_transport();
    negotiate_version_1(&mut transport);
    transport.write(reg::QUEUE_SEL, 0, 4).unwrap();
    transport.write(reg::QUEUE_NUM, 8, 4).unwrap();
    transport.write(reg::QUEUE_DESC_LOW, 0x1000, 4).unwrap();
    transport.write(reg::QUEUE_DESC_HIGH, 0, 4).unwrap();
    transport.write(reg::QUEUE_DRIVER_LOW, 0x2000, 4).unwrap();
    transport.write(reg::QUEUE_DEVICE_LOW, 0x3000, 4).unwrap();
    transport.write(reg::QUEUE_READY, 1, 4).unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK) as u64,
            4,
        )
        .unwrap();
    transport.write(reg::QUEUE_NOTIFY, 0, 4).unwrap();

    let state = state.lock();
    assert!(state.activated);
    assert_eq!(state.queues.len(), 2);
    assert_eq!(state.queues[0].size, 8);
    assert_eq!(state.queues[0].desc, 0x1000);
    assert_eq!(state.queues[0].avail, 0x2000);
    assert_eq!(state.queues[0].used, 0x3000);
    assert!(state.queues[0].ready);
    assert_eq!(state.notify_count, 1);
}

#[test_case]
fn virtio_mmio_ignores_queue_config_before_features() {
    let (mut transport, _state, _irq) = make_transport();
    transport.write(reg::QUEUE_SEL, 0, 4).unwrap();
    transport.write(reg::QUEUE_NUM, 8, 4).unwrap();
    transport.write(reg::QUEUE_READY, 1, 4).unwrap();
    assert_eq!(transport.read(reg::QUEUE_NUM, 4), 0);
    assert_eq!(transport.read(reg::QUEUE_READY, 4), 0);
}

#[test_case]
fn virtio_mmio_validates_queue_config() {
    let (mut transport, _state, _irq) = make_transport();
    negotiate_version_1(&mut transport);
    transport.write(reg::QUEUE_SEL, 0, 4).unwrap();
    transport.write(reg::QUEUE_NUM, 0, 4).unwrap();
    assert_eq!(transport.read(reg::QUEUE_NUM, 4), 0);
    transport.write(reg::QUEUE_NUM, 3, 4).unwrap();
    assert_eq!(transport.read(reg::QUEUE_NUM, 4), 0);
    transport.write(reg::QUEUE_NUM, 32, 4).unwrap();
    assert_eq!(transport.read(reg::QUEUE_NUM, 4), 0);
    transport.write(reg::QUEUE_NUM, 8, 4).unwrap();
    assert_eq!(transport.read(reg::QUEUE_NUM, 4), 8);

    transport.write(reg::QUEUE_READY, 2, 4).unwrap();
    assert_eq!(transport.read(reg::QUEUE_READY, 4), 0);
    transport.write(reg::QUEUE_READY, 1, 4).unwrap();
    assert_eq!(transport.read(reg::QUEUE_READY, 4), 1);

    transport.write(reg::QUEUE_SEL, 2, 4).unwrap();
    assert_eq!(transport.read(reg::QUEUE_NUM_MAX, 4), 0);
}

#[test_case]
fn virtio_mmio_locks_driver_features_after_features_ok() {
    let (mut transport, _state, _irq) = make_transport();
    negotiate_version_1(&mut transport);
    // FEATURES_OK is already set: further DRIVER_FEATURES writes must be ignored.
    transport.write(reg::DRIVER_FEATURES_SEL, 0, 4).unwrap();
    transport.write(reg::DRIVER_FEATURES, 1, 4).unwrap();
    assert_eq!(transport.read(reg::DRIVER_FEATURES, 4), 0);
}

#[test_case]
fn virtio_mmio_ignores_notify_for_unready_queue() {
    let (mut transport, state, _irq) = make_transport();
    negotiate_version_1(&mut transport);
    transport.write(reg::QUEUE_SEL, 0, 4).unwrap();
    transport.write(reg::QUEUE_NUM, 8, 4).unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK) as u64,
            4,
        )
        .unwrap();
    transport.write(reg::QUEUE_NOTIFY, 0, 4).unwrap();
    assert_eq!(state.lock().notify_count, 0);

    transport.write(reg::QUEUE_READY, 1, 4).unwrap();
    transport.write(reg::QUEUE_NOTIFY, 0, 4).unwrap();
    assert_eq!(state.lock().notify_count, 1);
}

#[test_case]
fn virtio_mmio_device_epoch_lifecycle() {
    let (mut transport, state, _irq) = make_transport();
    assert_eq!(state.lock().device_epoch, 1);
    negotiate_version_1(&mut transport);
    transport.write(reg::QUEUE_SEL, 0, 4).unwrap();
    transport.write(reg::QUEUE_READY, 1, 4).unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK) as u64,
            4,
        )
        .unwrap();
    assert_eq!(state.lock().handle.as_ref().unwrap().device_epoch(), 1);
    transport.write(reg::STATUS, 0, 4).unwrap();
    assert_eq!(state.lock().device_epoch, 2);
}

#[test_case]
fn virtio_mmio_stale_handle_after_reset() {
    let (mut transport, state, irq) = make_transport();
    negotiate_version_1(&mut transport);
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK) as u64,
            4,
        )
        .unwrap();
    let handle = state.lock().handle.clone().unwrap();
    transport.write(reg::STATUS, 0, 4).unwrap();
    handle.signal_used(0, 0);
    assert_eq!(transport.read(reg::INTERRUPT_STATUS, 4), 0);
    assert_eq!(irq.asserts.load(Ordering::Acquire), 0);
}

#[test_case]
fn virtio_mmio_interrupt_status_and_ack() {
    let (mut transport, state, irq) = make_transport();
    negotiate_version_1(&mut transport);
    transport.write(reg::QUEUE_SEL, 0, 4).unwrap();
    transport.write(reg::QUEUE_READY, 1, 4).unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK) as u64,
            4,
        )
        .unwrap();

    let handle = state.lock().handle.clone().unwrap();
    let epoch = state
        .lock()
        .queues
        .first()
        .map(|queue| queue.epoch)
        .unwrap_or(0);
    handle.signal_used(0, epoch);
    assert_eq!(transport.read(reg::INTERRUPT_STATUS, 4), INT_VRING as u64);
    assert_eq!(irq.asserts.load(Ordering::Acquire), 1);
    transport
        .write(reg::INTERRUPT_ACK, INT_VRING as u64, 4)
        .unwrap();
    assert_eq!(transport.read(reg::INTERRUPT_STATUS, 4), 0);
    assert_eq!(irq.deasserts.load(Ordering::Acquire), 1);

    handle.notify_config_changed();
    assert_eq!(transport.read(reg::INTERRUPT_STATUS, 4), INT_CONFIG as u64);
    assert_eq!(transport.read(reg::CONFIG_GENERATION, 4), 1);
}

#[test_case]
fn virtio_mmio_config_space_and_reset() {
    let (mut transport, state, _irq) = make_transport();
    assert_eq!(transport.read(MMIO_CONFIG_SPACE, 4), 0x4433_2211);
    transport.write(MMIO_CONFIG_SPACE, 0xaabb_ccdd, 4).unwrap();
    assert_eq!(transport.read(MMIO_CONFIG_SPACE, 4), 0xaabb_ccdd);

    negotiate_version_1(&mut transport);
    transport.write(reg::STATUS, 0, 4).unwrap();
    assert_eq!(transport.status(), DeviceStatus::EMPTY);
    assert_eq!(state.lock().reset_count, 1);
}

#[test_case]
fn backend_protocol_queue_messages() {
    let target = VirtioBackendTarget {
        instance: VirtioBackendZoneInstance {
            zone_id: 1,
            generation: 7,
        },
        device_id: 2,
        device_epoch: 4,
    };
    let config = QueueConfig {
        index: 1,
        size: 8,
        desc: 0x1000,
        avail: 0x2000,
        used: 0x3000,
        ready: true,
        epoch: 5,
    };

    let message = msg_queue_config(target, 11, &config);
    assert_eq!(
        message.header.abi_version,
        abi_backend::VIRTIO_BACKEND_ABI_VERSION
    );
    assert_eq!(message.header.op, abi_backend::op::QUEUE_CONFIG);
    assert_eq!(message.header.sequence, 11);
    assert_eq!(message.header.queue_index, 1);
    assert_eq!(message.header.queue_epoch, 5);
    assert_eq!(message.header.target.device_epoch, 4);
    let payload = unsafe { message.payload.queue_config };
    assert_eq!(payload.size, 8);
    assert_eq!(payload.flags & abi_backend::queue_flags::READY, 1);
    assert_eq!(payload.desc, 0x1000);
    assert_eq!(payload.avail, 0x2000);
    assert_eq!(payload.used, 0x3000);

    let message = msg_queue_notify(
        target,
        NotifyData {
            queue_index: 1,
            queue_epoch: 5,
            raw: 0x55,
        },
    );
    assert_eq!(message.header.op, abi_backend::op::QUEUE_NOTIFY);
    assert_eq!(message.header.queue_epoch, 5);
    assert_eq!(unsafe { message.payload.queue_notify }.data, 0x55);
    assert_eq!(
        msg_activate(target, 12).header.op,
        abi_backend::op::ACTIVATE
    );
    assert_eq!(
        msg_ack(target, 12, abi_backend::status::OK).header.op,
        abi_backend::op::ACK
    );
    assert_eq!(msg_get_descriptor(target, 9).header.sequence, 9);

    let completion = msg_completion(target, 1, 5, 42);
    assert_eq!(completion.header.op, abi_backend::op::COMPLETION);
    assert_eq!(completion.header.sequence, 42);
    assert_eq!(completion.header.queue_epoch, 5);
    let completion_ack = msg_completion_ack(target, 1, 5, 42, abi_backend::status::OK);
    assert_eq!(completion_ack.header.op, abi_backend::op::COMPLETION_ACK);
    assert_eq!(completion_ack.header.sequence, 42);

    let reset = msg_queue_reset(target, 43, 1, 6);
    assert_eq!(reset.header.op, abi_backend::op::QUEUE_RESET);
    assert_eq!(reset.header.sequence, 43);
    assert_eq!(reset.header.queue_epoch, 6);
}

#[test_case]
fn backend_protocol_features_and_config() {
    let target = VirtioBackendTarget {
        instance: VirtioBackendZoneInstance {
            zone_id: 1,
            generation: 7,
        },
        device_id: 2,
        device_epoch: 4,
    };
    let mut features = FeatureSet::EMPTY;
    features.insert(feature::VERSION_1);
    let message = msg_features_accepted(target, 13, &features);
    assert_eq!(message.header.op, abi_backend::op::FEATURES_ACCEPTED);
    assert_eq!(message.header.sequence, 13);
    assert_eq!(unsafe { message.payload.features }.features[1], 1);

    let read = msg_config_read(target, 3, 4, 4, 7);
    assert_eq!(read.header.op, abi_backend::op::CONFIG_READ);
    assert_eq!(read.header.sequence, 3);
    let config = unsafe { read.payload.config };
    assert_eq!(config.offset, 4);
    assert_eq!(config.config_revision, 7);

    let write = msg_config_write(target, 4, 0, &[0xaa, 0xbb], 8);
    let payload = unsafe { write.payload.config };
    assert_eq!(write.header.op, abi_backend::op::CONFIG_WRITE);
    assert_eq!(payload.is_write, 1);
    assert_eq!(payload.len, 2);
    assert_eq!(payload.config_revision, 8);
    assert_eq!(&payload.data[..2], &[0xaa, 0xbb]);
    let ack = msg_config_write_ack(target, 4, abi_backend::status::OK, 9);
    assert_eq!(ack.header.op, abi_backend::op::CONFIG_WRITE_ACK);
    assert_eq!(unsafe { ack.payload.config_changed }.config_revision, 9);

    let changed = msg_config_changed(target, 11);
    assert_eq!(changed.header.op, abi_backend::op::CONFIG_CHANGED);
    assert_eq!(
        unsafe { changed.payload.config_changed }.config_revision,
        11
    );
}

#[test_case]
fn virtio_mmio_clearing_driver_ok_invalidates_handle() {
    let (mut transport, state, irq) = make_transport();
    negotiate_version_1(&mut transport);
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK) as u64,
            4,
        )
        .unwrap();
    let handle = state.lock().handle.clone().unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK) as u64,
            4,
        )
        .unwrap();
    handle.signal_used(0, 0);
    assert_eq!(transport.read(reg::INTERRUPT_STATUS, 4), 0);
    assert_eq!(irq.asserts.load(Ordering::Acquire), 0);
}

#[test_case]
fn virtio_mmio_completion_requires_ready_queue() {
    let (mut transport, state, irq) = make_transport();
    negotiate_version_1(&mut transport);
    transport.write(reg::QUEUE_SEL, 0, 4).unwrap();
    transport.write(reg::QUEUE_READY, 1, 4).unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK) as u64,
            4,
        )
        .unwrap();
    let handle = state.lock().handle.clone().unwrap();
    transport.write(reg::QUEUE_READY, 0, 4).unwrap();
    let epoch = state
        .lock()
        .queues
        .first()
        .map(|queue| queue.epoch)
        .unwrap_or(0);
    handle.signal_used(0, epoch);
    assert_eq!(transport.read(reg::INTERRUPT_STATUS, 4), 0);
    assert_eq!(irq.asserts.load(Ordering::Acquire), 0);
}

#[test_case]
fn virtio_mmio_completion_during_activate() {
    let (mut transport, _state, irq) = make_transport_with_activate_signal(true);
    negotiate_version_1(&mut transport);
    transport.write(reg::QUEUE_SEL, 0, 4).unwrap();
    transport.write(reg::QUEUE_NUM, 8, 4).unwrap();
    transport.write(reg::QUEUE_READY, 1, 4).unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK) as u64,
            4,
        )
        .unwrap();
    assert_eq!(transport.read(reg::INTERRUPT_STATUS, 4), INT_VRING as u64);
    assert_eq!(irq.asserts.load(Ordering::Acquire), 1);
}

#[test_case]
fn virtio_mmio_masks_suspend_feature() {
    let mut offered = features();
    offered.insert(feature::SUSPEND);
    let (mut transport, _state, _irq) = make_transport_with_features(offered, false);
    transport.write(reg::DEVICE_FEATURES_SEL, 1, 4).unwrap();
    assert_eq!(
        transport.read(reg::DEVICE_FEATURES, 4) & (1u64 << (feature::SUSPEND - 32)),
        0
    );
}

#[test_case]
fn virtio_mmio_rejects_stale_queue_epoch() {
    let (mut transport, state, irq) = make_transport();
    negotiate_version_1(&mut transport);
    transport.write(reg::QUEUE_SEL, 0, 4).unwrap();
    transport.write(reg::QUEUE_READY, 1, 4).unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK) as u64,
            4,
        )
        .unwrap();
    let handle = state.lock().handle.clone().unwrap();
    let epoch = state
        .lock()
        .queues
        .first()
        .map(|queue| queue.epoch)
        .unwrap_or(0);
    handle.signal_used(0, epoch.wrapping_add(1));
    assert_eq!(transport.read(reg::INTERRUPT_STATUS, 4), 0);
    assert_eq!(irq.asserts.load(Ordering::Acquire), 0);
}

#[test_case]
fn virtio_mmio_completion_above_queue_63() {
    let (device, state) = MockDevice::new_with_queues(features(), false, 65);
    let irq = MockIrq::new();
    let sink: Arc<dyn IrqSink> = irq.clone();
    let mut transport = MmioTransport::new(Box::new(device), 1, 0, 0x42, sink);
    negotiate_version_1(&mut transport);
    transport.write(reg::QUEUE_SEL, 64, 4).unwrap();
    transport.write(reg::QUEUE_READY, 1, 4).unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK) as u64,
            4,
        )
        .unwrap();
    let handle = state.lock().handle.clone().unwrap();
    let epoch = state
        .lock()
        .queues
        .get(64)
        .map(|queue| queue.epoch)
        .unwrap_or(0);
    handle.signal_used(64, epoch);
    assert_eq!(transport.read(reg::INTERRUPT_STATUS, 4), INT_VRING as u64);
    assert_eq!(irq.asserts.load(Ordering::Acquire), 1);
}

#[test_case]
fn virtio_mmio_reset_failure_marks_failed() {
    let (mut transport, state, _irq) = make_transport();
    negotiate_version_1(&mut transport);
    transport.write(reg::QUEUE_SEL, 0, 4).unwrap();
    transport.write(reg::QUEUE_READY, 1, 4).unwrap();
    transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK) as u64,
            4,
        )
        .unwrap();
    state.lock().fail_reset = true;
    assert!(transport.reset().is_err());
    assert_eq!(transport.status().bits(), status::FAILED);
    assert_eq!(state.lock().reset_count, 1);
}

#[test_case]
fn virtio_mmio_queue_ready_failure_rolls_back() {
    let (mut transport, state, _irq) = make_transport();
    negotiate_version_1(&mut transport);
    state.lock().fail_queue_ready = true;
    assert!(transport.write(reg::QUEUE_READY, 1, 4).is_err());
    assert_eq!(transport.read(reg::QUEUE_READY, 4), 0);
}

#[test_case]
fn virtio_mmio_activate_failure_invalidates_handle() {
    let (mut transport, state, irq) = make_transport();
    negotiate_version_1(&mut transport);
    transport.write(reg::QUEUE_SEL, 0, 4).unwrap();
    transport.write(reg::QUEUE_READY, 1, 4).unwrap();
    state.lock().fail_activate = true;
    assert!(transport
        .write(
            reg::STATUS,
            (status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK) as u64,
            4,
        )
        .is_err());
    assert!(transport.status().contains(status::FAILED));
    let handle = state.lock().handle.clone().unwrap();
    let epoch = state
        .lock()
        .queues
        .first()
        .map(|queue| queue.epoch)
        .unwrap_or(0);
    handle.signal_used(0, epoch);
    assert_eq!(transport.read(reg::INTERRUPT_STATUS, 4), 0);
    assert_eq!(irq.asserts.load(Ordering::Acquire), 0);
}
