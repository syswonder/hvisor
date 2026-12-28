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
//! GIC INTIDs, shared by GICv2 and GICv3. Raw values are classified once where
//! they come from hardware, the guest or the board config.
//!
//! `IntId` and the kind types (`SgiId`, ...) only say what kind a number is.
//! `Virt<T>` and `Phys<T>` also say whose numbering it is in: the guest's
//! (vINTID) or the host GIC's (pINTID). Passthrough LPIs are renumbered;
//! passthrough PPIs and SPIs keep their number (`identity()`).
// Not every GIC version uses every accessor.
#![allow(dead_code)]
use core::fmt;
use core::marker::PhantomData;

pub(crate) const SGI_BASE: u32 = 0;
pub(crate) const SGI_COUNT: u32 = 16;
pub(crate) const PPI_BASE: u32 = SGI_BASE + SGI_COUNT;
pub(crate) const PPI_COUNT: u32 = 16;
pub(crate) const SPI_BASE: u32 = PPI_BASE + PPI_COUNT;
// INTIDs 1020-1023 are special values returned by the IAR, not interrupts.
pub(crate) const SPI_COUNT: u32 = 1020 - SPI_BASE;
// LPIs exist only on GICv3 (delivered through the ITS).
pub(crate) const LPI_BASE: u32 = 8192;
// GICD_TYPER.IDbits allows at most 24 INTID bits.
pub(crate) const LPI_COUNT: u32 = (1 << 24) - LPI_BASE;

pub(crate) const SGIS_NUM: usize = SGI_COUNT as usize;

/// A GIC INTID that names an interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntId {
    Sgi(SgiId),
    Ppi(PpiId),
    Spi(SpiId),
    Lpi(LpiId),
}

impl IntId {
    pub const fn new(raw: u32) -> Option<Self> {
        if let Some(id) = SgiId::new(raw) {
            Some(Self::Sgi(id))
        } else if let Some(id) = PpiId::new(raw) {
            Some(Self::Ppi(id))
        } else if let Some(id) = SpiId::new(raw) {
            Some(Self::Spi(id))
        } else if let Some(id) = LpiId::new(raw) {
            Some(Self::Lpi(id))
        } else {
            None
        }
    }

    /// For board constants: fails the build on an invalid INTID.
    pub const fn from_const(raw: u32) -> Self {
        match Self::new(raw) {
            Some(id) => id,
            None => panic!("invalid GIC INTID"),
        }
    }

    pub const fn raw(self) -> u32 {
        match self {
            Self::Sgi(id) => id.raw(),
            Self::Ppi(id) => id.raw(),
            Self::Spi(id) => id.raw(),
            Self::Lpi(id) => id.raw(),
        }
    }

    pub const fn index(self) -> usize {
        self.raw() as usize
    }
}

impl TryFrom<u32> for IntId {
    type Error = u32;

    fn try_from(raw: u32) -> Result<Self, u32> {
        Self::new(raw).ok_or(raw)
    }
}

impl TryFrom<usize> for IntId {
    type Error = usize;

    fn try_from(raw: usize) -> Result<Self, usize> {
        u32::try_from(raw).ok().and_then(Self::new).ok_or(raw)
    }
}

impl fmt::Display for IntId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.raw())
    }
}

// For each INTID kind (SGI/PPI/SPI/LPI): a newtype with new/from_const/raw/index,
// From<_> for IntId, TryFrom<usize> and Display.
macro_rules! intid_kind {
    ($name:ident($repr:ty), $variant:ident, $base:expr, $count:expr) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $name($repr);

        impl $name {
            pub const fn new(raw: u32) -> Option<Self> {
                if raw.wrapping_sub($base) < $count {
                    Some(Self(raw as $repr))
                } else {
                    None
                }
            }

            /// For constants: fails the build on an INTID of another kind.
            pub const fn from_const(raw: u32) -> Self {
                match Self::new(raw) {
                    Some(id) => id,
                    None => panic!(concat!("invalid ", stringify!($name))),
                }
            }

            pub const fn raw(self) -> u32 {
                self.0 as u32
            }

            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }

        impl From<$name> for IntId {
            fn from(id: $name) -> Self {
                Self::$variant(id)
            }
        }

        impl TryFrom<usize> for $name {
            type Error = usize;

            fn try_from(raw: usize) -> Result<Self, usize> {
                match IntId::try_from(raw) {
                    Ok(IntId::$variant(id)) => Ok(id),
                    _ => Err(raw),
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

intid_kind!(SgiId(u8), Sgi, SGI_BASE, SGI_COUNT);
intid_kind!(PpiId(u8), Ppi, PPI_BASE, PPI_COUNT);
intid_kind!(SpiId(u16), Spi, SPI_BASE, SPI_COUNT);
intid_kind!(LpiId(u32), Lpi, LPI_BASE, LPI_COUNT);

impl SgiId {
    pub const fn from_low_4_bits(raw: u64) -> Self {
        Self((raw & 0xf) as u8)
    }

    pub fn all() -> impl Iterator<Item = Self> {
        (0..SGI_COUNT as u8).map(Self)
    }
}

/// A PPI or SPI, the only kinds a hardware List register can deactivate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HwIntId {
    Ppi(PpiId),
    Spi(SpiId),
}

impl HwIntId {
    pub const fn new(id: IntId) -> Option<Self> {
        match id {
            IntId::Ppi(id) => Some(Self::Ppi(id)),
            IntId::Spi(id) => Some(Self::Spi(id)),
            IntId::Sgi(_) | IntId::Lpi(_) => None,
        }
    }

    pub const fn intid(self) -> IntId {
        match self {
            Self::Ppi(id) => IntId::Ppi(id),
            Self::Spi(id) => IntId::Spi(id),
        }
    }

    pub const fn raw(self) -> u32 {
        match self {
            Self::Ppi(id) => id.raw(),
            Self::Spi(id) => id.raw(),
        }
    }
}

impl From<HwIntId> for IntId {
    fn from(id: HwIntId) -> Self {
        id.intid()
    }
}

impl fmt::Display for HwIntId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.raw())
    }
}

impl TryFrom<usize> for HwIntId {
    type Error = usize;

    fn try_from(raw: usize) -> Result<Self, usize> {
        IntId::try_from(raw).ok().and_then(Self::new).ok_or(raw)
    }
}

/// The guest's INTID numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VirtDomain {}

/// The host GIC's INTID numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhysDomain {}

pub type Virt<T> = InDomain<VirtDomain, T>;
pub type Phys<T> = InDomain<PhysDomain, T>;
pub type VIntId = Virt<IntId>;
pub type PIntId = Phys<IntId>;

/// An INTID of kind `T` in numbering `D`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InDomain<D, T>(T, PhantomData<D>);

impl<D, T: Copy> InDomain<D, T> {
    /// Call only where `id` is read from `D`'s side: a guest register, the IAR, a mapping table.
    pub const fn new(id: T) -> Self {
        Self(id, PhantomData)
    }

    pub const fn get(self) -> T {
        self.0
    }
}

// For each kind: raw/index, TryFrom<usize> and Display in either domain.
macro_rules! in_domain_kind {
    ($($kind:ty),*) => {$(
        impl<D> InDomain<D, $kind> {
            pub const fn raw(self) -> u32 {
                self.0.raw()
            }

            pub const fn index(self) -> usize {
                self.0.raw() as usize
            }
        }

        impl<D> TryFrom<usize> for InDomain<D, $kind> {
            type Error = usize;

            fn try_from(raw: usize) -> Result<Self, usize> {
                <$kind>::try_from(raw).map(Self::new)
            }
        }

        impl<D> fmt::Display for InDomain<D, $kind> {
            fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    )*};
}

in_domain_kind!(IntId, SgiId, PpiId, SpiId, LpiId, HwIntId);

// Widening a kind to `IntId` keeps the domain.
macro_rules! in_domain_into_intid {
    ($($kind:ty),*) => {$(
        impl<D> From<InDomain<D, $kind>> for InDomain<D, IntId> {
            fn from(id: InDomain<D, $kind>) -> Self {
                Self::new(id.0.into())
            }
        }
    )*};
}

in_domain_into_intid!(SgiId, PpiId, SpiId, LpiId, HwIntId);

impl<D> From<InDomain<D, SpiId>> for InDomain<D, HwIntId> {
    fn from(id: InDomain<D, SpiId>) -> Self {
        Self::new(HwIntId::Spi(id.0))
    }
}

impl<D> InDomain<D, IntId> {
    pub const fn sgi(self) -> Option<InDomain<D, SgiId>> {
        match self.0 {
            IntId::Sgi(id) => Some(InDomain::new(id)),
            _ => None,
        }
    }

    pub const fn lpi(self) -> Option<InDomain<D, LpiId>> {
        match self.0 {
            IntId::Lpi(id) => Some(InDomain::new(id)),
            _ => None,
        }
    }

    pub const fn hw(self) -> Option<InDomain<D, HwIntId>> {
        match HwIntId::new(self.0) {
            Some(id) => Some(InDomain::new(id)),
            None => None,
        }
    }
}

impl<D> InDomain<D, SgiId> {
    pub fn all() -> impl Iterator<Item = Self> {
        SgiId::all().map(Self::new)
    }
}

impl Phys<HwIntId> {
    /// The vINTID of this passthrough PPI or SPI: the same number.
    pub const fn identity(self) -> Virt<HwIntId> {
        InDomain::new(self.0)
    }
}

impl Virt<HwIntId> {
    /// The pINTID behind this passthrough PPI or SPI: the same number.
    pub const fn identity(self) -> Phys<HwIntId> {
        InDomain::new(self.0)
    }
}

/// For board constants: the INTIDs in `raw`; fails the build on an
/// invalid one or one not below `CONFIG_MAX_INTERRUPTS`.
pub const fn gic_intids<const N: usize>(raw: [u32; N]) -> [IntId; N] {
    let mut ids = [IntId::Sgi(SgiId(0)); N];
    let mut i = 0;
    while i < N {
        assert!(
            (raw[i] as usize) < crate::config::CONFIG_MAX_INTERRUPTS,
            "INTID beyond CONFIG_MAX_INTERRUPTS"
        );
        ids[i] = IntId::from_const(raw[i]);
        i += 1;
    }
    ids
}
