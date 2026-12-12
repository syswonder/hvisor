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

//! VirtIO v1.4 core types, feature sets, status flags, and error definitions.

use core::fmt;

/// Standard VirtIO v1.4 reserved feature bit indices (Section 6).
pub mod feature {
    pub const RING_INDIRECT_DESC: u32 = 28;
    pub const RING_EVENT_IDX: u32 = 29;
    pub const VERSION_1: u32 = 32;
    pub const ACCESS_PLATFORM: u32 = 33;
    pub const RING_PACKED: u32 = 34;
    pub const IN_ORDER: u32 = 35;
    pub const ORDER_PLATFORM: u32 = 36;
    pub const SR_IOV: u32 = 37;
    pub const NOTIFICATION_DATA: u32 = 38;
    pub const NOTIF_CONFIG_DATA: u32 = 39;
    pub const RING_RESET: u32 = 40;
    pub const ADMIN_VQ: u32 = 41;
    pub const SUSPEND: u32 = 42;
}

/// Standard VirtIO device type IDs (Section 5).
pub mod device_id {
    pub const NET: u32 = 1;
    pub const BLK: u32 = 2;
    pub const CONSOLE: u32 = 3;
    pub const RNG: u32 = 4;
    pub const GPU: u32 = 16;
    pub const SCMI: u32 = 32;
}

/// 128-bit feature set aligned with VirtIO v1.4 multi-bank feature selection.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FeatureSet([u32; 4]);

impl FeatureSet {
    pub const EMPTY: Self = Self([0; 4]);

    pub const fn new() -> Self {
        Self::EMPTY
    }

    pub const fn from_u64(bits: u64) -> Self {
        Self([bits as u32, (bits >> 32) as u32, 0, 0])
    }

    pub const fn with_bit(mut self, bit: u32) -> Self {
        let bank = (bit / 32) as usize;
        if bank < 4 {
            self.0[bank] |= 1u32 << (bit % 32);
        }
        self
    }

    pub fn set(&mut self, bit: u32) {
        let bank = (bit / 32) as usize;
        if bank < 4 {
            self.0[bank] |= 1u32 << (bit % 32);
        }
    }

    pub fn clear(&mut self, bit: u32) {
        let bank = (bit / 32) as usize;
        if bank < 4 {
            self.0[bank] &= !(1u32 << (bit % 32));
        }
    }

    pub const fn contains(&self, bit: u32) -> bool {
        let bank = (bit / 32) as usize;
        if bank < 4 {
            (self.0[bank] & (1u32 << (bit % 32))) != 0
        } else {
            false
        }
    }

    pub const fn bank(&self, index: u32) -> u32 {
        let idx = index as usize;
        if idx < 4 {
            self.0[idx]
        } else {
            0
        }
    }

    pub fn set_bank(&mut self, index: u32, value: u32) {
        let idx = index as usize;
        if idx < 4 {
            self.0[idx] = value;
        }
    }

    pub const fn intersect(&self, other: &Self) -> Self {
        Self([
            self.0[0] & other.0[0],
            self.0[1] & other.0[1],
            self.0[2] & other.0[2],
            self.0[3] & other.0[3],
        ])
    }

    pub const fn is_subset_of(&self, superset: &Self) -> bool {
        (self.0[0] & !superset.0[0]) == 0
            && (self.0[1] & !superset.0[1]) == 0
            && (self.0[2] & !superset.0[2]) == 0
            && (self.0[3] & !superset.0[3]) == 0
    }
}

/// VirtIO v1.4 Device Status field (Section 2.1).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DeviceStatus(u8);

impl DeviceStatus {
    pub const EMPTY: Self = Self(0);
    pub const ACKNOWLEDGE: u8 = 1 << 0;
    pub const DRIVER: u8 = 1 << 1;
    pub const DRIVER_OK: u8 = 1 << 2;
    pub const FEATURES_OK: u8 = 1 << 3;
    pub const DEVICE_NEEDS_RESET: u8 = 1 << 6;
    pub const FAILED: u8 = 1 << 7;

    pub const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn contains(self, flag: u8) -> bool {
        (self.0 & flag) == flag
    }

    pub fn insert(&mut self, flag: u8) {
        self.0 |= flag;
    }

    pub fn remove(&mut self, flag: u8) {
        self.0 &= !flag;
    }
}

/// Shared memory region descriptor (VirtIO v1.2+ / v1.4 Section 2.10).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShmRegion {
    pub id: u8,
    pub base: u64,
    pub len: u64,
}

/// Queue notification payload (supports VIRTIO_F_NOTIFICATION_DATA).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NotifyData {
    pub queue_index: u16,
    pub raw: u32,
}

impl NotifyData {
    pub const fn simple(queue_index: u16) -> Self {
        Self {
            queue_index,
            raw: queue_index as u32,
        }
    }
}

/// Direction of a guest DMA memory access.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DmaAccess {
    Read,
    Write,
}

/// Transport-neutral VirtQueue configuration snapshot.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct QueueConfig {
    pub index: u16,
    pub size: u16,
    pub desc_gpa: u64,
    pub avail_gpa: u64,
    pub used_gpa: u64,
    pub ready: bool,
}

/// Errors produced by VirtIO core, queue processing, or zone DMA validation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VirtioError {
    InvalidQueue(u16),
    InvalidQueueSize(u16),
    InvalidDescriptor(&'static str),
    OutOfBoundsDma { addr: u64, len: usize },
    StaleZoneInstance { zone_id: u32, generation: u32 },
    ZoneStopping { zone_id: u32, generation: u32 },
    UnsupportedFeature(&'static str),
    DeviceState(&'static str),
    Backend(String),
}

impl fmt::Display for VirtioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidQueue(q) => write!(f, "invalid virtqueue index {q}"),
            Self::InvalidQueueSize(sz) => write!(f, "invalid virtqueue size {sz}"),
            Self::InvalidDescriptor(msg) => write!(f, "invalid virtqueue descriptor: {msg}"),
            Self::OutOfBoundsDma { addr, len } => {
                write!(f, "guest DMA out of bounds: addr={addr:#x} len={len:#x}")
            }
            Self::StaleZoneInstance {
                zone_id,
                generation,
            } => {
                write!(f, "stale zone instance ({zone_id}, gen={generation})")
            }
            Self::ZoneStopping {
                zone_id,
                generation,
            } => {
                write!(f, "zone instance ({zone_id}, gen={generation}) is stopping")
            }
            Self::UnsupportedFeature(msg) => write!(f, "unsupported virtio feature: {msg}"),
            Self::DeviceState(msg) => write!(f, "invalid device state: {msg}"),
            Self::Backend(msg) => write!(f, "backend error: {msg}"),
        }
    }
}

impl std::error::Error for VirtioError {}
