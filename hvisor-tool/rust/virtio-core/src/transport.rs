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

//! Transport-neutral VirtIO v1.4 boundaries:
//! - VirtioTransportHandle (Device -> Transport)
//! - VirtioDevice (Transport -> Device)

use std::sync::Arc;

use crate::queue::VirtQueue;
use crate::spec::{FeatureSet, NotifyData, ShmRegion, VirtioError};
use crate::zone::{GuestMemory, ZoneInstance};

pub trait VirtioTransportHandle: Send + Sync {
    fn zone_instance(&self) -> ZoneInstance;
    fn device_instance_id(&self) -> u32;
    fn signal_used(&self, queue_index: u16);
    fn notify_config_changed(&self);
    fn signal_needs_reset(&self);
    fn guest_memory(&self) -> &dyn GuestMemory;
}

pub trait VirtioDevice: Send + Sync {
    fn device_id(&self) -> u32;

    fn vendor_id(&self) -> u32 {
        0x4856_4953
    }

    fn num_queues(&self) -> u16;
    fn queue_max_size(&self, queue_index: u16) -> u16;
    fn device_features(&self) -> FeatureSet;

    fn finalize_features(&mut self, accepted: &FeatureSet) -> Result<(), VirtioError> {
        if !accepted.contains(crate::spec::feature::VERSION_1) {
            return Err(VirtioError::UnsupportedFeature(
                "VIRTIO_F_VERSION_1 is required",
            ));
        }
        Ok(())
    }

    fn read_config(&self, offset: u64, data: &mut [u8]);
    fn write_config(&mut self, _offset: u64, _data: &[u8]) {}

    fn shm_region(&self, _id: u8) -> Option<ShmRegion> {
        None
    }

    fn activate(
        &mut self,
        handle: Arc<dyn VirtioTransportHandle>,
        queues: Vec<VirtQueue>,
    ) -> Result<(), VirtioError>;

    fn notify_queue(&mut self, queue_index: u16, data: NotifyData) -> Result<(), VirtioError>;

    fn reset_queue(&mut self, _queue_index: u16) -> Result<(), VirtioError> {
        Err(VirtioError::UnsupportedFeature(
            "VIRTIO_F_RING_RESET not supported",
        ))
    }

    fn reset(&mut self);

    fn close(&mut self) {
        self.reset();
    }
}
