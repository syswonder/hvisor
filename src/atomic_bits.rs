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
//! Fixed-size atomic bitmap for sets of numbers that any CPU may add to, such
//! as pending guest IRQs or LPI slots.
//!
//! A register value, or a mask whose width the hardware defines (GICv2 SGI
//! sources, LoongArch IPI status), stays a plain atomic integer.
use core::sync::atomic::{AtomicU64, Ordering};

/// Atomic bitmap of `WORDS * 64` bits.
pub struct AtomicBits<const WORDS: usize>([AtomicU64; WORDS]);

#[allow(dead_code)]
impl<const WORDS: usize> AtomicBits<WORDS> {
    pub const fn new() -> Self {
        Self([const { AtomicU64::new(0) }; WORDS])
    }

    pub fn set(&self, bit: usize) {
        self.word(bit).fetch_or(bit_mask(bit), Ordering::Release);
    }

    pub fn clear(&self, bit: usize) {
        self.word(bit).fetch_and(!bit_mask(bit), Ordering::AcqRel);
    }

    pub fn test(&self, bit: usize) -> bool {
        self.word(bit).load(Ordering::Acquire) & bit_mask(bit) != 0
    }

    pub fn test_and_set(&self, bit: usize) -> bool {
        let mask = bit_mask(bit);
        self.word(bit).fetch_or(mask, Ordering::AcqRel) & mask != 0
    }

    pub fn test_and_clear(&self, bit: usize) -> bool {
        let mask = bit_mask(bit);
        self.word(bit).fetch_and(!mask, Ordering::AcqRel) & mask != 0
    }

    /// Atomically clear and return the lowest set bit.
    pub fn claim_first(&self) -> Option<usize> {
        (0..WORDS).find_map(|index| self.claim_first_in(index, u64::MAX))
    }

    /// Atomically clear and return the lowest set bit of word `index` that is
    /// also set in `allowed`.
    pub fn claim_first_in(&self, index: usize, allowed: u64) -> Option<usize> {
        let word = &self.0[index];
        let mut old = word.load(Ordering::Acquire);
        while old & allowed != 0 {
            let bit = (old & allowed).trailing_zeros() as usize;
            let new = old & !(1 << bit);
            match word.compare_exchange(old, new, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(index * 64 + bit),
                Err(current) => old = current,
            }
        }
        None
    }

    /// Clear every bit, passing each one that was set to `f`.
    pub fn take_each(&self, mut f: impl FnMut(usize)) {
        for index in 0..WORDS {
            let mut bits = self.swap_word(index, 0);
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                f(index * 64 + bit);
            }
        }
    }

    pub fn clear_all(&self) {
        for word in &self.0 {
            word.store(0, Ordering::Release);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|word| word.load(Ordering::Acquire) == 0)
    }

    pub fn load_word(&self, index: usize) -> u64 {
        self.0[index].load(Ordering::Acquire)
    }

    pub fn swap_word(&self, index: usize, value: u64) -> u64 {
        self.0[index].swap(value, Ordering::AcqRel)
    }

    pub fn or_word(&self, index: usize, bits: u64) {
        self.0[index].fetch_or(bits, Ordering::Release);
    }

    fn word(&self, bit: usize) -> &AtomicU64 {
        &self.0[bit / 64]
    }
}

pub const fn bitmap_words(bits: usize) -> usize {
    (bits + 63) / 64
}

fn bit_mask(bit: usize) -> u64 {
    1 << (bit % 64)
}
