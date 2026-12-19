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
// Passthrough LPI table.
//
// ITS commands of passthrough devices are rewritten and forwarded to the
// physical ITS, so the INTID they map there is a physical one. hvisor picks it:
// table slot N is physical LPI 8192 + N, so a physical LPI finds its entry
// without a search. The guest's vINTID is kept only in this table and never
// reaches the physical ITS.
//
// Slots are allocated and freed on the ITS command path, which holds the
// command queue lock. The IRQ path and the flush only read the atomic entry.
use crate::atomic_bits::bitmap_words;
use crate::config::CONFIG_PASSTHROUGH_LPI_SLOTS;
use crate::consts::MAX_CPU_NUM;
use crate::cpu_data::get_cpu_data;
use crate::device::irqchip::{LpiId, Phys, Virt, LPI_BASE};
use alloc::vec::Vec;
use bit_field::BitField;
use core::sync::atomic::{AtomicU16, AtomicU64, Ordering};

pub const PT_LPI_SLOTS: usize = CONFIG_PASSTHROUGH_LPI_SLOTS;
pub const PT_LPI_WORDS: usize = bitmap_words(PT_LPI_SLOTS);

/// Guest target of a mapping: zone, vINTID and vICID; the physical LPI is 8192 + slot.
#[derive(Clone, Copy, Debug)]
pub struct PtLpiTarget {
    pub zone_id: usize,
    pub vintid: Virt<LpiId>,
    pub vicid: usize,
}

/// Guest source of a mapping: zone, vDeviceID and EventID.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PtLpiOwner {
    pub zone_id: usize,
    pub vdev_id: u32,
    pub event_id: u32,
}

struct PtLpiEntry {
    // valid [63], zone ID [47:32], vINTID [31:0]
    word: AtomicU64,
    vicid: AtomicU16,
}

impl PtLpiEntry {
    const fn empty() -> Self {
        Self {
            word: AtomicU64::new(0),
            vicid: AtomicU16::new(0),
        }
    }

    fn load(&self) -> Option<PtLpiTarget> {
        let word = self.word.load(Ordering::Acquire);
        if !word.get_bit(63) {
            return None;
        }
        Some(PtLpiTarget {
            zone_id: word.get_bits(32..48) as usize,
            vintid: Virt::new(LpiId::new(word.get_bits(0..32) as u32)?),
            vicid: self.vicid.load(Ordering::Acquire) as usize,
        })
    }

    fn store(&self, zone_id: usize, vintid: Virt<LpiId>, vicid: usize) {
        self.vicid.store(vicid as u16, Ordering::Relaxed);
        let mut word = 0u64;
        word.set_bit(63, true); // valid
        word.set_bits(32..48, zone_id as u64);
        word.set_bits(0..32, vintid.raw() as u64);
        self.word.store(word, Ordering::Release);
    }

    fn set_vicid(&self, vicid: usize) {
        self.vicid.store(vicid as u16, Ordering::Release);
    }

    fn invalidate(&self) {
        self.word.store(0, Ordering::Release);
    }
}

static PT_LPI_ENTRIES: [PtLpiEntry; PT_LPI_SLOTS] = [const { PtLpiEntry::empty() }; PT_LPI_SLOTS];

pub fn slot_to_pintid(slot: usize) -> Phys<LpiId> {
    Phys::new(LpiId::from_const(LPI_BASE + slot as u32))
}

pub fn pt_target_by_slot(slot: usize) -> Option<PtLpiTarget> {
    PT_LPI_ENTRIES.get(slot)?.load()
}

pub fn pt_target_by_pintid(pintid: Phys<LpiId>) -> Option<(usize, PtLpiTarget)> {
    let slot = (pintid.raw() - LPI_BASE) as usize;
    Some((slot, pt_target_by_slot(slot)?))
}

pub fn pt_pintids_by_vintid(
    zone_id: usize,
    vintid: Virt<LpiId>,
) -> impl Iterator<Item = Phys<LpiId>> {
    (0..PT_LPI_SLOTS).filter_map(move |slot| {
        let target = pt_target_by_slot(slot)?;
        (target.zone_id == zone_id && target.vintid == vintid).then(|| slot_to_pintid(slot))
    })
}

pub struct PtLpiRegistry {
    slots: Vec<SlotState>,
    draining: Vec<usize>,
    devices: Vec<PtDevice>,
}

impl PtLpiRegistry {
    pub fn new() -> Self {
        Self {
            slots: alloc::vec![SlotState::Free; PT_LPI_SLOTS],
            draining: Vec::new(),
            devices: Vec::new(),
        }
    }

    /// Map one event of a device recorded by `map_device()`; a live mapping of
    /// the same event is updated in place. Returns the slot, or `None` when
    /// the device is not recorded, the EventID is out of its range, or the
    /// table is full.
    pub fn map(&mut self, owner: PtLpiOwner, vintid: Virt<LpiId>, vicid: usize) -> Option<usize> {
        let device = self
            .devices
            .iter()
            .find(|device| device.zone_id == owner.zone_id && device.vdev_id == owner.vdev_id)?;
        if owner.event_id as u64 >= 1u64 << device.event_id_bits {
            return None;
        }
        let slot = match self.find(owner.zone_id, owner.vdev_id, owner.event_id) {
            Some(slot) => slot,
            None => self
                .slots
                .iter()
                .position(|state| matches!(state, SlotState::Free))?,
        };
        self.slots[slot] = SlotState::Live(owner);
        PT_LPI_ENTRIES[slot].store(owner.zone_id, vintid, vicid);
        Some(slot)
    }

    pub fn find(&self, zone_id: usize, vdev_id: u32, event_id: u32) -> Option<usize> {
        self.slots.iter().position(|state| {
            matches!(state, SlotState::Live(owner)
                if owner.zone_id == zone_id && owner.vdev_id == vdev_id && owner.event_id == event_id)
        })
    }

    pub fn set_vicid(&self, slot: usize, vicid: usize) {
        PT_LPI_ENTRIES[slot].set_vicid(vicid);
    }

    /// Mark a slot for freeing; `finish_unmap()` frees it once the physical
    /// ITS has executed the command.
    pub fn unmap(&mut self, slot: usize) {
        if let SlotState::Live(owner) = self.slots[slot] {
            self.slots[slot] = SlotState::Draining(owner);
            self.draining.push(slot);
        }
    }

    /// Record a MAPD. Any earlier mapping of the device, and every event
    /// mapped through it, goes away; `pdev` is `None` for V=0.
    pub fn map_device(&mut self, zone_id: usize, vdev_id: u32, pdev: Option<(u32, u32)>) {
        for slot in 0..PT_LPI_SLOTS {
            if matches!(self.slots[slot], SlotState::Live(owner)
                if owner.zone_id == zone_id && owner.vdev_id == vdev_id)
            {
                self.unmap(slot);
            }
        }
        self.devices
            .retain(|device| device.zone_id != zone_id || device.vdev_id != vdev_id);
        if let Some((pdev_id, event_id_bits)) = pdev {
            self.devices.push(PtDevice {
                zone_id,
                vdev_id,
                pdev_id,
                event_id_bits,
            });
        }
    }

    /// Forget a zone. Returns the physical DeviceIDs it left mapped; the
    /// caller unmaps them in the physical ITS before `finish_unmap()`.
    pub fn unmap_zone(&mut self, zone_id: usize) -> Vec<u32> {
        for slot in 0..PT_LPI_SLOTS {
            if matches!(self.slots[slot], SlotState::Live(owner) if owner.zone_id == zone_id) {
                self.unmap(slot);
            }
        }
        let mut pdev_ids = Vec::new();
        self.devices.retain(|device| {
            if device.zone_id != zone_id {
                return true;
            }
            pdev_ids.push(device.pdev_id);
            false
        });
        pdev_ids
    }

    /// Free the slots marked by `unmap()`. Call only after the physical ITS
    /// has executed the commands that unmapped them.
    pub fn finish_unmap(&mut self) {
        for slot in self.draining.drain(..) {
            PT_LPI_ENTRIES[slot].invalidate();
            for cpu in 0..MAX_CPU_NUM {
                let pending = &get_cpu_data(cpu).vcpu.arch.pending_msi_pt;
                if pending.test(slot) {
                    pending.clear(slot);
                }
            }
            self.slots[slot] = SlotState::Free;
        }
    }
}

#[derive(Clone, Copy)]
enum SlotState {
    Free,
    Live(PtLpiOwner),
    // Unmapped by the guest; reserved until the physical ITS has executed the
    // command, so in-flight LPIs still find the entry.
    Draining(PtLpiOwner),
}

// Device mapping of a zone: vDeviceID -> pDeviceID.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PtDevice {
    zone_id: usize,
    vdev_id: u32,
    pdev_id: u32,
    event_id_bits: u32,
}
