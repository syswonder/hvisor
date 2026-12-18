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

//! Internal VirtIO protocol value types used by hvisor's transport.

use hvisor_abi::virtio::spec;

/// Number of 32-bit feature banks exposed by this transport implementation.
pub const FEATURE_BANKS: usize = 4;

/// A 128-bit VirtIO feature set, split into four 32-bit banks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FeatureSet {
    banks: [u32; FEATURE_BANKS],
}

impl FeatureSet {
    pub const EMPTY: Self = Self {
        banks: [0; FEATURE_BANKS],
    };

    pub const fn from_banks(banks: [u32; FEATURE_BANKS]) -> Self {
        Self { banks }
    }

    pub fn bank(&self, index: usize) -> u32 {
        self.banks.get(index).copied().unwrap_or(0)
    }

    pub fn set_bank(&mut self, index: usize, value: u32) {
        if let Some(bank) = self.banks.get_mut(index) {
            *bank = value;
        }
    }

    pub fn insert(&mut self, bit: u32) {
        if let Some(bank) = self.banks.get_mut((bit / 32) as usize) {
            *bank |= 1 << (bit % 32);
        }
    }

    pub fn remove(&mut self, bit: u32) {
        if let Some(bank) = self.banks.get_mut((bit / 32) as usize) {
            *bank &= !(1 << (bit % 32));
        }
    }

    pub fn contains(&self, bit: u32) -> bool {
        self.banks
            .get((bit / 32) as usize)
            .map(|bank| bank & (1 << (bit % 32)) != 0)
            .unwrap_or(false)
    }

    pub fn is_subset_of(&self, other: &Self) -> bool {
        self.banks
            .iter()
            .zip(other.banks.iter())
            .all(|(a, b)| a & !b == 0)
    }

    pub fn intersect(&self, other: &Self) -> Self {
        let mut result = Self::EMPTY;
        for i in 0..FEATURE_BANKS {
            result.banks[i] = self.banks[i] & other.banks[i];
        }
        result
    }
}

/// VirtIO device status bits.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DeviceStatus {
    bits: u8,
}

impl DeviceStatus {
    pub const EMPTY: Self = Self { bits: 0 };

    pub const fn from_bits(bits: u8) -> Self {
        Self { bits }
    }

    pub const fn bits(self) -> u8 {
        self.bits
    }

    pub const fn contains(self, bitmap: u8) -> bool {
        self.bits & bitmap != 0
    }

    pub fn insert(&mut self, bitmap: u8) {
        self.bits |= bitmap;
    }

    pub fn remove(&mut self, bitmap: u8) {
        self.bits &= !bitmap;
    }
}

/// Data attached to a queue notification.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NotifyData {
    pub queue_index: u16,
    pub queue_epoch: u32,
    pub raw: u32,
}

/// A configured transport queue. The backend owns the data-plane state
/// (`last_avail_idx`, descriptor parsing, used-ring updates).
///
/// `desc`, `avail` and `used` are guest-physical addresses supplied by the
/// guest. The backend must validate and translate them through the zone's
/// memory/IOMMU abstraction before dereferencing them; the transport does not
/// parse or trust the rings.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct QueueConfig {
    pub index: u16,
    pub size: u16,
    pub desc: u64,
    pub avail: u64,
    pub used: u64,
    pub ready: bool,
    pub epoch: u32,
}

/// Optional shared-memory region exposed by a device.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShmRegion {
    pub id: u8,
    pub base: u64,
    pub len: u64,
}

pub use spec::VIRTIO_VENDOR_ID;
