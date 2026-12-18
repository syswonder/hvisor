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

//! Transport/backend boundary.
//!
//! The transport owns the guest-visible MMIO/PCI state machine. The backend
//! owns the virtqueue data plane and the device-specific protocol. A backend
//! receives queue notifications and reports completions through the transport
//! handle; it never implements MMIO/PCI registers itself.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::error::HvResult;

use super::spec::{DeviceStatus, FeatureSet, NotifyData, QueueConfig, ShmRegion};

/// IRQ sink used by a transport to assert/deassert a guest interrupt.
///
/// The transport owns the line-level state and calls `deassert_irq` when all
/// pending interrupt bits have been acknowledged. A sink is allowed to make
/// `deassert_irq` a no-op on architectures that cannot lower an IRQ line.
pub trait IrqSink: Send + Sync {
    fn assert_irq(&self, zone_id: u32, irq_id: u32);
    fn deassert_irq(&self, _zone_id: u32, _irq_id: u32) {}
}

/// Transport-side handle given to a backend so it can report completed work.
pub trait VirtioTransportHandle: Send + Sync {
    fn device_id(&self) -> u32;
    fn zone_id(&self) -> u32;
    fn zone_generation(&self) -> u32;
    fn device_epoch(&self) -> u32;
    fn signal_used(&self, queue: u16, queue_epoch: u32) -> bool;
    fn notify_config_changed(&self);
    fn signal_needs_reset(&self);
}

/// Device-side interface implemented by a VirtIO backend.
///
/// It contains no MMIO/PCI register state. The transport calls these methods
/// after it has validated/decoded the guest-visible control plane.
pub trait VirtioDevice: Send {
    fn device_id(&self) -> u32;
    fn vendor_id(&self) -> u32 {
        super::spec::VIRTIO_VENDOR_ID
    }
    fn num_queues(&self) -> u16;
    fn queue_max_size(&self, queue: u16) -> u16;
    fn device_features(&self) -> FeatureSet;

    fn read_config(&self, offset: u64, out: &mut [u8]);
    fn write_config(&mut self, _offset: u64, _data: &[u8]) {}

    fn set_status(&mut self, _status: DeviceStatus) {}

    /// Called for a QueueNotify register write.
    fn notify_queue(&mut self, _queue: u16, _data: NotifyData) -> HvResult {
        Ok(())
    }

    /// Called when a queue is marked ready/unready, including after a queue
    /// reset. The backend can update its data-plane queue state from `config`.
    fn queue_ready(&mut self, _config: QueueConfig) -> HvResult {
        Ok(())
    }

    fn reset_queue(&mut self, _queue: u16) -> HvResult {
        Ok(())
    }

    /// Called once when the driver reaches DRIVER_OK. The backend receives
    /// the final queue configuration and owns the data-plane VirtQueue state.
    fn activate(
        &mut self,
        _handle: Arc<dyn VirtioTransportHandle>,
        _queues: Vec<QueueConfig>,
    ) -> HvResult {
        Ok(())
    }

    /// Called when FEATURES_OK is being negotiated.
    fn finalize_features(&mut self, _features: &FeatureSet) -> HvResult {
        Ok(())
    }

    fn reset(&mut self) -> HvResult {
        Ok(())
    }

    /// Called when the transport starts a new device lifecycle. Setup messages
    /// before ACTIVATE must use this epoch.
    fn set_device_epoch(&mut self, _epoch: u32) {}

    fn close(&mut self) -> HvResult {
        self.reset()
    }

    fn shm_region(&self, _id: u8) -> Option<ShmRegion> {
        None
    }
}
