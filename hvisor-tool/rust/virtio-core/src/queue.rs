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

//! Transport-independent VirtIO v1.4 Split VirtQueue engine.

use core::sync::atomic::{fence, Ordering};

use crate::spec::{DmaAccess, QueueConfig, VirtioError};
use crate::zone::{GuestMemory, ZoneInstance};

pub const VRING_DESC_F_NEXT: u16 = 1;
pub const VRING_DESC_F_WRITE: u16 = 2;
pub const VRING_DESC_F_INDIRECT: u16 = 4;

pub const VRING_USED_F_NO_NOTIFY: u16 = 1;
pub const VRING_AVAIL_F_NO_INTERRUPT: u16 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VringDesc {
    pub addr: u64,
    pub len: u32,
    pub flags: u16,
    pub next: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VringUsedElem {
    pub id: u32,
    pub len: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DescSegment {
    pub addr: u64,
    pub len: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DescriptorChain {
    pub head_index: u16,
    pub readable: Vec<DescSegment>,
    pub writable: Vec<DescSegment>,
}

#[derive(Clone, Debug)]
pub struct VirtQueue {
    config: QueueConfig,
    event_idx: bool,
    last_avail_idx: u16,
    last_used_idx: u16,
}

impl VirtQueue {
    pub fn new(config: QueueConfig, event_idx: bool) -> Result<Self, VirtioError> {
        if config.size == 0 || !config.size.is_power_of_two() {
            return Err(VirtioError::InvalidQueueSize(config.size));
        }
        Ok(Self {
            config,
            event_idx,
            last_avail_idx: 0,
            last_used_idx: 0,
        })
    }

    pub fn index(&self) -> u16 {
        self.config.index
    }

    pub fn size(&self) -> u16 {
        self.config.size
    }

    pub fn config(&self) -> QueueConfig {
        self.config
    }

    pub fn reset(&mut self) {
        self.last_avail_idx = 0;
        self.last_used_idx = 0;
        self.config.ready = false;
    }

    fn desc_table_bytes(&self) -> usize {
        self.config.size as usize * core::mem::size_of::<VringDesc>()
    }

    fn avail_ring_bytes(&self) -> usize {
        4 + self.config.size as usize * 2 + 2
    }

    fn used_ring_bytes(&self) -> usize {
        4 + self.config.size as usize * core::mem::size_of::<VringUsedElem>() + 2
    }

    fn read_avail_idx(
        &self,
        mem: &dyn GuestMemory,
        inst: ZoneInstance,
        dev_id: u32,
    ) -> Result<u16, VirtioError> {
        let avail = mem.acquire_dma(
            inst,
            dev_id,
            self.config.avail_gpa,
            self.avail_ring_bytes(),
            DmaAccess::Read,
        )?;
        let idx = u16::from_le(avail.read_obj::<u16>(2)?);
        fence(Ordering::Acquire);
        Ok(idx)
    }

    fn read_avail_flags(
        &self,
        mem: &dyn GuestMemory,
        inst: ZoneInstance,
        dev_id: u32,
    ) -> Result<u16, VirtioError> {
        let avail = mem.acquire_dma(
            inst,
            dev_id,
            self.config.avail_gpa,
            self.avail_ring_bytes(),
            DmaAccess::Read,
        )?;
        Ok(u16::from_le(avail.read_obj::<u16>(0)?))
    }

    fn read_used_event(
        &self,
        mem: &dyn GuestMemory,
        inst: ZoneInstance,
        dev_id: u32,
    ) -> Result<u16, VirtioError> {
        let avail = mem.acquire_dma(
            inst,
            dev_id,
            self.config.avail_gpa,
            self.avail_ring_bytes(),
            DmaAccess::Read,
        )?;
        let offset = 4 + self.config.size as usize * 2;
        Ok(u16::from_le(avail.read_obj::<u16>(offset)?))
    }

    fn write_avail_event(
        &self,
        mem: &dyn GuestMemory,
        inst: ZoneInstance,
        dev_id: u32,
        event: u16,
    ) -> Result<(), VirtioError> {
        let mut used = mem.acquire_dma(
            inst,
            dev_id,
            self.config.used_gpa,
            self.used_ring_bytes(),
            DmaAccess::Write,
        )?;
        let offset = 4 + self.config.size as usize * core::mem::size_of::<VringUsedElem>();
        used.write_obj::<u16>(offset, event.to_le())?;
        fence(Ordering::SeqCst);
        Ok(())
    }

    pub fn pop_chain(
        &mut self,
        mem: &dyn GuestMemory,
        inst: ZoneInstance,
        dev_id: u32,
    ) -> Result<Option<DescriptorChain>, VirtioError> {
        if !self.config.ready {
            return Ok(None);
        }
        let avail_idx = self.read_avail_idx(mem, inst, dev_id)?;
        if avail_idx == self.last_avail_idx {
            return Ok(None);
        }

        let ring_slot = (self.last_avail_idx % self.config.size) as usize;
        let head_index = {
            let avail = mem.acquire_dma(
                inst,
                dev_id,
                self.config.avail_gpa,
                self.avail_ring_bytes(),
                DmaAccess::Read,
            )?;
            u16::from_le(avail.read_obj::<u16>(4 + ring_slot * 2)?)
        };

        if head_index >= self.config.size {
            return Err(VirtioError::InvalidDescriptor(
                "head descriptor index out of bounds",
            ));
        }

        let desc_table = mem.acquire_dma(
            inst,
            dev_id,
            self.config.desc_gpa,
            self.desc_table_bytes(),
            DmaAccess::Read,
        )?;

        let mut readable = Vec::new();
        let mut writable = Vec::new();
        let mut cur = head_index;
        let mut steps = 0u16;
        let mut saw_writable = false;

        loop {
            if steps >= self.config.size {
                return Err(VirtioError::InvalidDescriptor(
                    "descriptor chain cycle detected",
                ));
            }
            steps += 1;

            let desc = desc_table
                .read_obj::<VringDesc>(cur as usize * core::mem::size_of::<VringDesc>())?;
            let addr = u64::from_le(desc.addr);
            let len = u32::from_le(desc.len);
            let flags = u16::from_le(desc.flags);
            let next = u16::from_le(desc.next);

            if (flags & VRING_DESC_F_INDIRECT) != 0 {
                if (flags & VRING_DESC_F_NEXT) != 0 {
                    return Err(VirtioError::InvalidDescriptor(
                        "indirect descriptor must not set NEXT",
                    ));
                }
                Self::parse_indirect(
                    mem,
                    inst,
                    dev_id,
                    addr,
                    len,
                    &mut readable,
                    &mut writable,
                    &mut saw_writable,
                )?;
                break;
            }

            let is_write = (flags & VRING_DESC_F_WRITE) != 0;
            if is_write {
                saw_writable = true;
                writable.push(DescSegment { addr, len });
            } else {
                if saw_writable {
                    return Err(VirtioError::InvalidDescriptor(
                        "readable descriptor follows writable descriptor",
                    ));
                }
                readable.push(DescSegment { addr, len });
            }

            if (flags & VRING_DESC_F_NEXT) == 0 {
                break;
            }
            if next >= self.config.size {
                return Err(VirtioError::InvalidDescriptor(
                    "chained descriptor index out of bounds",
                ));
            }
            cur = next;
        }

        self.last_avail_idx = self.last_avail_idx.wrapping_add(1);
        if self.event_idx {
            let _ = self.write_avail_event(mem, inst, dev_id, self.last_avail_idx);
        }

        Ok(Some(DescriptorChain {
            head_index,
            readable,
            writable,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn parse_indirect(
        mem: &dyn GuestMemory,
        inst: ZoneInstance,
        dev_id: u32,
        table_addr: u64,
        table_len: u32,
        readable: &mut Vec<DescSegment>,
        writable: &mut Vec<DescSegment>,
        saw_writable: &mut bool,
    ) -> Result<(), VirtioError> {
        let desc_sz = core::mem::size_of::<VringDesc>();
        if table_len == 0 || (table_len as usize) % desc_sz != 0 {
            return Err(VirtioError::InvalidDescriptor(
                "invalid indirect descriptor table length",
            ));
        }
        let count = (table_len as usize) / desc_sz;
        if count > u16::MAX as usize {
            return Err(VirtioError::InvalidDescriptor(
                "indirect descriptor table too large",
            ));
        }
        let table = mem.acquire_dma(
            inst,
            dev_id,
            table_addr,
            table_len as usize,
            DmaAccess::Read,
        )?;

        let mut cur = 0usize;
        let mut steps = 0usize;
        loop {
            if steps >= count {
                return Err(VirtioError::InvalidDescriptor(
                    "indirect descriptor chain cycle detected",
                ));
            }
            steps += 1;

            let desc = table.read_obj::<VringDesc>(cur * desc_sz)?;
            let addr = u64::from_le(desc.addr);
            let len = u32::from_le(desc.len);
            let flags = u16::from_le(desc.flags);
            let next = u16::from_le(desc.next) as usize;

            if (flags & VRING_DESC_F_INDIRECT) != 0 {
                return Err(VirtioError::InvalidDescriptor(
                    "nested indirect descriptor forbidden",
                ));
            }

            let is_write = (flags & VRING_DESC_F_WRITE) != 0;
            if is_write {
                *saw_writable = true;
                writable.push(DescSegment { addr, len });
            } else {
                if *saw_writable {
                    return Err(VirtioError::InvalidDescriptor(
                        "indirect readable descriptor follows writable descriptor",
                    ));
                }
                readable.push(DescSegment { addr, len });
            }

            if (flags & VRING_DESC_F_NEXT) == 0 {
                break;
            }
            if next >= count {
                return Err(VirtioError::InvalidDescriptor(
                    "indirect descriptor next out of bounds",
                ));
            }
            cur = next;
        }
        Ok(())
    }

    pub fn push_used(
        &mut self,
        mem: &dyn GuestMemory,
        inst: ZoneInstance,
        dev_id: u32,
        head_index: u16,
        written_len: u32,
    ) -> Result<bool, VirtioError> {
        let old_used = self.last_used_idx;
        let slot = (old_used % self.config.size) as usize;
        let new_used = old_used.wrapping_add(1);

        {
            let mut used = mem.acquire_dma(
                inst,
                dev_id,
                self.config.used_gpa,
                self.used_ring_bytes(),
                DmaAccess::Write,
            )?;
            let elem = VringUsedElem {
                id: (head_index as u32).to_le(),
                len: written_len.to_le(),
            };
            used.write_obj(4 + slot * core::mem::size_of::<VringUsedElem>(), elem)?;
            fence(Ordering::Release);
            used.write_obj::<u16>(2, new_used.to_le())?;
        }
        self.last_used_idx = new_used;
        fence(Ordering::SeqCst);

        if self.event_idx {
            let used_event = self.read_used_event(mem, inst, dev_id)?;
            Ok(new_used.wrapping_sub(used_event).wrapping_sub(1) < new_used.wrapping_sub(old_used))
        } else {
            let flags = self.read_avail_flags(mem, inst, dev_id)?;
            Ok((flags & VRING_AVAIL_F_NO_INTERRUPT) == 0)
        }
    }
}
