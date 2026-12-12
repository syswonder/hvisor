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

//! Zone instance identity, DMA translation, and per-zone drain management.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::spec::{DmaAccess, VirtioError};

/// Unique identifier for a single live incarnation of a zone.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ZoneInstance {
    pub zone_id: u32,
    pub generation: u32,
}

impl ZoneInstance {
    pub const fn new(zone_id: u32, generation: u32) -> Self {
        Self {
            zone_id,
            generation,
        }
    }
}

impl From<hvisor_abi::HvZoneOwnerArgs> for ZoneInstance {
    fn from(args: hvisor_abi::HvZoneOwnerArgs) -> Self {
        Self::new(args.zone_id, args.zone_generation)
    }
}

impl From<ZoneInstance> for hvisor_abi::HvZoneOwnerArgs {
    fn from(inst: ZoneInstance) -> Self {
        Self {
            zone_id: inst.zone_id,
            zone_generation: inst.generation,
        }
    }
}

/// Host-mapped contiguous guest RAM region belonging to a ZoneInstance.
#[derive(Clone, Copy, Debug)]
pub struct ZoneMemRegion {
    pub guest_ipa: u64,
    pub host_addr: usize,
    pub len: u64,
}

/// Transport-neutral DMA address translation interface.
pub trait GuestMemory: Send + Sync {
    fn acquire_dma(
        &self,
        inst: ZoneInstance,
        dev_id: u32,
        addr: u64,
        len: usize,
        access: DmaAccess,
    ) -> Result<DmaSlice, VirtioError>;
}

/// RAII handle to a translated guest RAM slice guarded by a per-zone lease.
pub struct DmaSlice {
    ptr: *mut u8,
    len: usize,
    _lease: Option<ZoneLease>,
}

unsafe impl Send for DmaSlice {}
unsafe impl Sync for DmaSlice {}

impl DmaSlice {
    /// # Safety
    /// ptr must remain valid for len bytes while lease is held.
    pub unsafe fn from_raw(ptr: *mut u8, len: usize, lease: Option<ZoneLease>) -> Self {
        Self {
            ptr,
            len,
            _lease: lease,
        }
    }

    pub fn as_ptr(&self) -> *const u8 {
        self.ptr
    }

    pub fn as_mut_ptr(&self) -> *mut u8 {
        self.ptr
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_slice(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }

    pub fn read_obj<T: Copy>(&self, offset: usize) -> Result<T, VirtioError> {
        let size = core::mem::size_of::<T>();
        let end = offset
            .checked_add(size)
            .ok_or(VirtioError::OutOfBoundsDma {
                addr: offset as u64,
                len: size,
            })?;
        if end > self.len {
            return Err(VirtioError::OutOfBoundsDma {
                addr: offset as u64,
                len: size,
            });
        }
        Ok(unsafe { core::ptr::read_unaligned(self.ptr.add(offset) as *const T) })
    }

    pub fn write_obj<T: Copy>(&mut self, offset: usize, val: T) -> Result<(), VirtioError> {
        let size = core::mem::size_of::<T>();
        let end = offset
            .checked_add(size)
            .ok_or(VirtioError::OutOfBoundsDma {
                addr: offset as u64,
                len: size,
            })?;
        if end > self.len {
            return Err(VirtioError::OutOfBoundsDma {
                addr: offset as u64,
                len: size,
            });
        }
        unsafe { core::ptr::write_unaligned(self.ptr.add(offset) as *mut T, val) };
        Ok(())
    }
}

struct ZoneSlot {
    inst: ZoneInstance,
    regions: Vec<ZoneMemRegion>,
    stopping: AtomicBool,
    in_flight: AtomicUsize,
    drain_mu: Mutex<()>,
    drain_cv: Condvar,
}

impl ZoneSlot {
    fn new(inst: ZoneInstance, regions: Vec<ZoneMemRegion>) -> Self {
        Self {
            inst,
            regions,
            stopping: AtomicBool::new(false),
            in_flight: AtomicUsize::new(0),
            drain_mu: Mutex::new(()),
            drain_cv: Condvar::new(),
        }
    }

    fn try_acquire(self: &Arc<Self>) -> Result<ZoneLease, VirtioError> {
        if self.stopping.load(Ordering::Acquire) {
            return Err(VirtioError::ZoneStopping {
                zone_id: self.inst.zone_id,
                generation: self.inst.generation,
            });
        }
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        if self.stopping.load(Ordering::Acquire) {
            let prev = self.in_flight.fetch_sub(1, Ordering::AcqRel);
            if prev == 1 {
                let _g = self.drain_mu.lock().unwrap();
                self.drain_cv.notify_all();
            }
            return Err(VirtioError::ZoneStopping {
                zone_id: self.inst.zone_id,
                generation: self.inst.generation,
            });
        }
        Ok(ZoneLease {
            slot: Arc::clone(self),
        })
    }

    fn translate_gpa(&self, ipa: u64, len: usize) -> Option<*mut u8> {
        let len_u64 = len as u64;
        for region in &self.regions {
            let Some(offset) = ipa.checked_sub(region.guest_ipa) else {
                continue;
            };
            let Some(remaining) = region.len.checked_sub(offset) else {
                continue;
            };
            if len_u64 <= remaining {
                let host = region.host_addr.checked_add(offset as usize)?;
                return Some(host as *mut u8);
            }
        }
        None
    }

    fn drain(&self, timeout: Duration) -> Result<(), VirtioError> {
        self.stopping.store(true, Ordering::Release);
        if self.in_flight.load(Ordering::Acquire) == 0 {
            return Ok(());
        }
        let deadline = Instant::now() + timeout;
        let mut guard = self.drain_mu.lock().unwrap();
        while self.in_flight.load(Ordering::Acquire) != 0 {
            let now = Instant::now();
            if now >= deadline {
                return Err(VirtioError::Backend(format!(
                    "timed out draining zone ({}, gen={}) with {} in-flight ops",
                    self.inst.zone_id,
                    self.inst.generation,
                    self.in_flight.load(Ordering::Acquire)
                )));
            }
            let wait_for = deadline.saturating_duration_since(now);
            let (g, _) = self.drain_cv.wait_timeout(guard, wait_for).unwrap();
            guard = g;
        }
        Ok(())
    }
}

/// RAII lease tracking an in-flight backend operation on a specific zone instance.
pub struct ZoneLease {
    slot: Arc<ZoneSlot>,
}

impl Drop for ZoneLease {
    fn drop(&mut self) {
        if self.slot.in_flight.fetch_sub(1, Ordering::AcqRel) == 1
            && self.slot.stopping.load(Ordering::Acquire)
        {
            let _g = self.slot.drain_mu.lock().unwrap();
            self.slot.drain_cv.notify_all();
        }
    }
}

/// Registry of host-mapped zone RAM tables with per-zone generation validation
/// and per-zone drain isolation.
#[derive(Default)]
pub struct ZoneMemoryTable {
    zones: RwLock<BTreeMap<u32, Arc<ZoneSlot>>>,
}

impl ZoneMemoryTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_zone(
        &self,
        inst: ZoneInstance,
        regions: Vec<ZoneMemRegion>,
    ) -> Result<(), VirtioError> {
        if inst.zone_id == 0 || inst.generation == 0 {
            return Err(VirtioError::StaleZoneInstance {
                zone_id: inst.zone_id,
                generation: inst.generation,
            });
        }
        let mut zones = self.zones.write().unwrap();
        zones.insert(inst.zone_id, Arc::new(ZoneSlot::new(inst, regions)));
        Ok(())
    }

    pub fn acquire_lease(&self, inst: ZoneInstance) -> Result<ZoneLease, VirtioError> {
        let slot = {
            let zones = self.zones.read().unwrap();
            zones.get(&inst.zone_id).cloned()
        }
        .ok_or(VirtioError::StaleZoneInstance {
            zone_id: inst.zone_id,
            generation: inst.generation,
        })?;
        if slot.inst.generation != inst.generation {
            return Err(VirtioError::StaleZoneInstance {
                zone_id: inst.zone_id,
                generation: inst.generation,
            });
        }
        slot.try_acquire()
    }

    pub fn drain_and_remove(
        &self,
        inst: ZoneInstance,
        timeout: Duration,
    ) -> Result<Vec<ZoneMemRegion>, VirtioError> {
        let slot = {
            let zones = self.zones.read().unwrap();
            zones
                .get(&inst.zone_id)
                .filter(|s| s.inst.generation == inst.generation)
                .cloned()
        };
        let Some(slot) = slot else {
            return Ok(Vec::new());
        };
        slot.drain(timeout)?;
        let mut zones = self.zones.write().unwrap();
        if zones
            .get(&inst.zone_id)
            .is_some_and(|s| s.inst.generation == inst.generation)
        {
            zones.remove(&inst.zone_id);
        }
        Ok(slot.regions.clone())
    }

    pub fn zone_count(&self) -> usize {
        self.zones.read().unwrap().len()
    }
}

impl GuestMemory for ZoneMemoryTable {
    fn acquire_dma(
        &self,
        inst: ZoneInstance,
        _dev_id: u32,
        addr: u64,
        len: usize,
        _access: DmaAccess,
    ) -> Result<DmaSlice, VirtioError> {
        if len == 0 {
            return Err(VirtioError::OutOfBoundsDma { addr, len });
        }
        let slot = {
            let zones = self.zones.read().unwrap();
            zones.get(&inst.zone_id).cloned()
        }
        .ok_or(VirtioError::StaleZoneInstance {
            zone_id: inst.zone_id,
            generation: inst.generation,
        })?;
        if slot.inst.generation != inst.generation {
            return Err(VirtioError::StaleZoneInstance {
                zone_id: inst.zone_id,
                generation: inst.generation,
            });
        }
        let lease = slot.try_acquire()?;
        let ptr = slot
            .translate_gpa(addr, len)
            .ok_or(VirtioError::OutOfBoundsDma { addr, len })?;
        Ok(unsafe { DmaSlice::from_raw(ptr, len, Some(lease)) })
    }
}
