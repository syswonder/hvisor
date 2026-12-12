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

//! Transport-independent VirtIO block device (VirtIO v1.4 Section 5.2).

use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::sync::Arc;

use hvisor_virtio_core::{
    device_id, feature, DmaAccess, FeatureSet, NotifyData, VirtQueue, VirtioDevice, VirtioError,
    VirtioTransportHandle,
};

use crate::sys::linux::{block_device_size, fsync, pread, pwrite};

const VIRTIO_BLK_F_SIZE_MAX: u32 = 1;
const VIRTIO_BLK_F_SEG_MAX: u32 = 2;
const VIRTIO_BLK_F_BLK_SIZE: u32 = 6;
const VIRTIO_BLK_F_FLUSH: u32 = 9;

const VIRTIO_BLK_T_IN: u32 = 0;
const VIRTIO_BLK_T_OUT: u32 = 1;
const VIRTIO_BLK_T_FLUSH: u32 = 4;
const VIRTIO_BLK_T_GET_ID: u32 = 8;

const VIRTIO_BLK_S_OK: u8 = 0;
const VIRTIO_BLK_S_IOERR: u8 = 1;
const VIRTIO_BLK_S_UNSUPP: u8 = 2;

const SECTOR_SIZE: u64 = 512;
const QUEUE_MAX_SIZE: u16 = 256;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct VirtioBlkConfig {
    capacity: u64,
    size_max: u32,
    seg_max: u32,
    cylinders: u16,
    heads: u8,
    sectors: u8,
    blk_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VirtioBlkReqHdr {
    req_type: u32,
    reserved: u32,
    sector: u64,
}

pub struct VirtioBlk {
    file: File,
    config: VirtioBlkConfig,
    handle: Option<Arc<dyn VirtioTransportHandle>>,
    queue: Option<VirtQueue>,
}

impl VirtioBlk {
    pub fn open(img_path: &str) -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(img_path)
            .map_err(|e| format!("failed to open blk image `{img_path}`: {e}"))?;
        let size_bytes = block_device_size(file.as_raw_fd())
            .map_err(|e| format!("failed to stat blk image `{img_path}`: {e}"))?;
        let capacity = size_bytes / SECTOR_SIZE;
        let config = VirtioBlkConfig {
            capacity: capacity.to_le(),
            size_max: 0x0010_0000u32.to_le(),
            seg_max: (QUEUE_MAX_SIZE as u32 - 2).to_le(),
            cylinders: 0,
            heads: 0,
            sectors: 0,
            blk_size: (SECTOR_SIZE as u32).to_le(),
        };
        crate::sys::linux::log_info(&format!(
            "virtio_blk_init: {img_path}, size is {capacity} sectors"
        ));
        Ok(Self {
            file,
            config,
            handle: None,
            queue: None,
        })
    }

    fn read_full_at(&self, offset: u64, dst: &mut [u8]) -> Result<(), ()> {
        let mut done = 0usize;
        while done < dst.len() {
            let n = unsafe {
                pread(
                    self.file.as_raw_fd(),
                    dst.as_mut_ptr().add(done) as *mut _,
                    dst.len() - done,
                    (offset + done as u64) as i64,
                )
            };
            if n <= 0 {
                return Err(());
            }
            done += n as usize;
        }
        Ok(())
    }

    fn write_full_at(&self, offset: u64, src: &[u8]) -> Result<(), ()> {
        let mut done = 0usize;
        while done < src.len() {
            let n = unsafe {
                pwrite(
                    self.file.as_raw_fd(),
                    src.as_ptr().add(done) as *const _,
                    src.len() - done,
                    (offset + done as u64) as i64,
                )
            };
            if n <= 0 {
                return Err(());
            }
            done += n as usize;
        }
        Ok(())
    }
}

impl VirtioDevice for VirtioBlk {
    fn device_id(&self) -> u32 {
        device_id::BLK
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
            .with_bit(VIRTIO_BLK_F_SIZE_MAX)
            .with_bit(VIRTIO_BLK_F_SEG_MAX)
            .with_bit(VIRTIO_BLK_F_BLK_SIZE)
            .with_bit(VIRTIO_BLK_F_FLUSH)
    }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        let raw = unsafe {
            core::slice::from_raw_parts(
                &self.config as *const VirtioBlkConfig as *const u8,
                core::mem::size_of::<VirtioBlkConfig>(),
            )
        };
        let start = offset as usize;
        for (i, b) in data.iter_mut().enumerate() {
            *b = raw.get(start + i).copied().unwrap_or(0);
        }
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
            .ok_or(VirtioError::DeviceState("blk not activated"))?
            .clone();
        let Some(mut queue) = self.queue.take() else {
            return Ok(());
        };
        let mem = handle.guest_memory();
        let inst = handle.zone_instance();
        let dev_id = handle.device_instance_id();

        let res = (|| -> Result<(), VirtioError> {
            while let Some(chain) = queue.pop_chain(mem, inst, dev_id)? {
                if chain.readable.is_empty() || chain.writable.is_empty() {
                    return Err(VirtioError::InvalidDescriptor(
                        "blk missing header or status",
                    ));
                }
                let hdr_seg = chain.readable[0];
                if (hdr_seg.len as usize) < core::mem::size_of::<VirtioBlkReqHdr>() {
                    return Err(VirtioError::InvalidDescriptor("blk header too small"));
                }
                let hdr_slice = mem.acquire_dma(
                    inst,
                    dev_id,
                    hdr_seg.addr,
                    hdr_seg.len as usize,
                    DmaAccess::Read,
                )?;
                let hdr = hdr_slice.read_obj::<VirtioBlkReqHdr>(0)?;
                let req_type = u32::from_le(hdr.req_type);
                let mut disk_off = u64::from_le(hdr.sector).saturating_mul(SECTOR_SIZE);
                drop(hdr_slice);

                let status_seg = *chain.writable.last().unwrap();
                let mut written_bytes = 0u32;
                let status_byte = match req_type {
                    VIRTIO_BLK_T_IN => {
                        let data_segs = &chain.writable[..chain.writable.len() - 1];
                        let mut st = VIRTIO_BLK_S_OK;
                        for seg in data_segs {
                            let mut dma = mem.acquire_dma(
                                inst,
                                dev_id,
                                seg.addr,
                                seg.len as usize,
                                DmaAccess::Write,
                            )?;
                            if self.read_full_at(disk_off, dma.as_mut_slice()).is_err() {
                                st = VIRTIO_BLK_S_IOERR;
                                break;
                            }
                            disk_off += seg.len as u64;
                            written_bytes = written_bytes.saturating_add(seg.len);
                        }
                        st
                    }
                    VIRTIO_BLK_T_OUT => {
                        let mut st = VIRTIO_BLK_S_OK;
                        for seg in &chain.readable[1..] {
                            let dma = mem.acquire_dma(
                                inst,
                                dev_id,
                                seg.addr,
                                seg.len as usize,
                                DmaAccess::Read,
                            )?;
                            if self.write_full_at(disk_off, dma.as_slice()).is_err() {
                                st = VIRTIO_BLK_S_IOERR;
                                break;
                            }
                            disk_off += seg.len as u64;
                        }
                        st
                    }
                    VIRTIO_BLK_T_FLUSH => {
                        if unsafe { fsync(self.file.as_raw_fd()) } == 0 {
                            VIRTIO_BLK_S_OK
                        } else {
                            VIRTIO_BLK_S_IOERR
                        }
                    }
                    VIRTIO_BLK_T_GET_ID => {
                        let id = b"hvisor-blk";
                        if chain.writable.len() >= 2 {
                            let seg = chain.writable[0];
                            let mut dma = mem.acquire_dma(
                                inst,
                                dev_id,
                                seg.addr,
                                seg.len as usize,
                                DmaAccess::Write,
                            )?;
                            let n = id.len().min(dma.len());
                            dma.as_mut_slice()[..n].copy_from_slice(&id[..n]);
                            written_bytes = n as u32;
                        }
                        VIRTIO_BLK_S_OK
                    }
                    _ => VIRTIO_BLK_S_UNSUPP,
                };

                let mut st_dma = mem.acquire_dma(
                    inst,
                    dev_id,
                    status_seg.addr,
                    status_seg.len as usize,
                    DmaAccess::Write,
                )?;
                st_dma.as_mut_slice()[0] = status_byte;
                drop(st_dma);
                written_bytes = written_bytes.saturating_add(1);

                if queue.push_used(mem, inst, dev_id, chain.head_index, written_bytes)? {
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
