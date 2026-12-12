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

//! Transport-independent VirtIO entropy (RNG) device (VirtIO v1.4 Section 5.4).

use std::fs::File;
use std::io::Read;
use std::sync::Arc;

use hvisor_virtio_core::{
    device_id, feature, DmaAccess, FeatureSet, NotifyData, VirtQueue, VirtioDevice, VirtioError,
    VirtioTransportHandle,
};

const QUEUE_MAX_SIZE: u16 = 64;

pub struct VirtioRng {
    urandom: File,
    handle: Option<Arc<dyn VirtioTransportHandle>>,
    queue: Option<VirtQueue>,
}

impl VirtioRng {
    pub fn open() -> Result<Self, String> {
        let urandom =
            File::open("/dev/urandom").map_err(|e| format!("failed to open /dev/urandom: {e}"))?;
        Ok(Self {
            urandom,
            handle: None,
            queue: None,
        })
    }
}

impl VirtioDevice for VirtioRng {
    fn device_id(&self) -> u32 {
        device_id::RNG
    }

    fn num_queues(&self) -> u16 {
        1
    }

    fn queue_max_size(&self, _queue_index: u16) -> u16 {
        QUEUE_MAX_SIZE
    }

    fn device_features(&self) -> FeatureSet {
        FeatureSet::EMPTY
            .with_bit(feature::VERSION_1)
            .with_bit(feature::RING_INDIRECT_DESC)
            .with_bit(feature::RING_EVENT_IDX)
    }

    fn read_config(&self, _offset: u64, data: &mut [u8]) {
        data.fill(0);
    }

    fn activate(
        &mut self,
        handle: Arc<dyn VirtioTransportHandle>,
        mut queues: Vec<VirtQueue>,
    ) -> Result<(), VirtioError> {
        self.handle = Some(handle);
        self.queue = queues.drain(..).next();
        Ok(())
    }

    fn notify_queue(&mut self, queue_index: u16, _data: NotifyData) -> Result<(), VirtioError> {
        if queue_index != 0 {
            return Err(VirtioError::InvalidQueue(queue_index));
        }
        let handle = self
            .handle
            .as_ref()
            .ok_or(VirtioError::DeviceState("rng not activated"))?
            .clone();
        let Some(mut queue) = self.queue.take() else {
            return Ok(());
        };
        let mem = handle.guest_memory();
        let inst = handle.zone_instance();
        let dev_id = handle.device_instance_id();

        let res = (|| -> Result<(), VirtioError> {
            while let Some(chain) = queue.pop_chain(mem, inst, dev_id)? {
                let mut written = 0u32;
                for seg in &chain.writable {
                    let mut dma = mem.acquire_dma(
                        inst,
                        dev_id,
                        seg.addr,
                        seg.len as usize,
                        DmaAccess::Write,
                    )?;
                    self.urandom
                        .read_exact(dma.as_mut_slice())
                        .map_err(|e| VirtioError::Backend(format!("urandom read: {e}")))?;
                    written = written.saturating_add(seg.len);
                }
                if queue.push_used(mem, inst, dev_id, chain.head_index, written)? {
                    handle.signal_used(0);
                }
            }
            Ok(())
        })();
        self.queue = Some(queue);
        res
    }

    fn reset(&mut self) {
        self.queue = None;
        self.handle = None;
    }
}
