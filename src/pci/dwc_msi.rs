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

use alloc::collections::btree_map::BTreeMap;
use alloc::vec::Vec;
use spin::{Lazy, Mutex};

use crate::error::HvResult;
use crate::memory::Frame;
#[cfg(all(dwc_pcie, dwc_msi))]
use crate::{
    arch::GuestEdge,
    device::irqchip::{
        gic::v3::gicd::enable_spi, inject_irq, post_guest_irq, GuestIrq, Injection, Phys, SpiId,
        Virt,
    },
};

// DBI MSI register offsets
pub const PCIE_MSI_ADDR_LO: usize = 0x820;
pub const PCIE_MSI_ADDR_HI: usize = 0x824;
pub const PCIE_MSI_INTR0_ENABLE: usize = 0x828;
pub const PCIE_MSI_INTR0_MASK: usize = 0x82c;
pub const PCIE_MSI_INTR0_STATUS: usize = 0x830;

/// DesignWare native MSI domain configuration
/// Each PCIe RC (domain) has a set of 32 MSI vectors that can be distributed
/// across multiple VMs. This structure manages the allocation of these vectors
/// and provides storage for the MSI doorbell address.
#[derive(Debug, Copy, Clone)]
pub struct DwMsiBitOwner {
    pub zone_id: usize,
    /// Target vCPU used for injection when forwarding this MSI
    pub target_cpu: usize,
    /// First hardware MSI bit in this allocation
    pub start_hwirq_bit: u32,
    /// Number of contiguous vectors in this allocation
    pub num_vectors: u32,
}

impl DwMsiBitOwner {
    #[inline]
    pub fn contains_hwbit(&self, hwbit: u32) -> bool {
        hwbit >= self.start_hwirq_bit && hwbit < self.start_hwirq_bit + self.num_vectors
    }

    fn hwbit_mask(&self) -> u32 {
        msi_bit_mask(self.start_hwirq_bit, self.num_vectors)
    }
}

#[derive(Debug)]
pub struct DwMsiDomain {
    /// Physical page frame for the doorbell address
    /// Each domain has one unique doorbell that is written by hvisor
    pub doorbell_frame: Frame,

    /// Shared physical interrupt line used by this DWC RC MSI block
    pub irq: Phys<SpiId>,

    /// Per-zone allocation records for fast hwbit -> zone/cpu lookup
    pub bit_owners: Vec<DwMsiBitOwner>,
}

impl DwMsiDomain {
    /// Create a new DW MSI domain for a PCIe RC
    pub fn new(irq: Phys<SpiId>) -> HvResult<Self> {
        let doorbell_frame = Frame::new_zero()?;

        Ok(Self {
            doorbell_frame,
            irq,
            bit_owners: Vec::new(),
        })
    }

    /// Allocate a contiguous range of MSI vectors for a VM
    /// Returns the starting vector index if successful, or error if not enough vectors available
    pub fn allocate(&mut self, num_vectors: u32) -> HvResult<u32> {
        let used = self
            .bit_owners
            .iter()
            .fold(0, |bits, o| bits | o.hwbit_mask());
        (0..32)
            .take_while(|start| start + num_vectors <= 32)
            .find(|&start| msi_bit_mask(start, num_vectors) & used == 0)
            .ok_or(hv_err!(
                EINVAL,
                "Not enough MSI vectors available in domain"
            ))
    }

    /// Allocate MSI vectors for a zone and record the ownership mapping.
    pub fn allocate_for_zone(
        &mut self,
        zone_id: usize,
        target_cpu: usize,
        num_vectors: u32,
    ) -> HvResult<u32> {
        let start_hwirq_bit = self.allocate(num_vectors)?;
        self.bit_owners.push(DwMsiBitOwner {
            zone_id,
            target_cpu,
            start_hwirq_bit,
            num_vectors,
        });
        info!(
            "DW MSI owner added: cpu {}, vectors {}, range [{}..{}), total_owner_records {}",
            target_cpu,
            num_vectors,
            start_hwirq_bit,
            start_hwirq_bit + num_vectors,
            self.bit_owners.len()
        );
        Ok(start_hwirq_bit)
    }

    /// Find the owner record by hardware MSI bit.
    pub fn find_owner_by_hwbit(&self, hwbit: u32) -> Option<DwMsiBitOwner> {
        self.bit_owners
            .iter()
            .copied()
            .find(|owner| owner.contains_hwbit(hwbit))
    }

    /// Get the physical address of the doorbell for this domain
    pub fn doorbell_paddr(&self) -> u64 {
        self.doorbell_frame.start_paddr() as u64
    }
}

/// Global storage for DW MSI domain configurations
/// Indexed by domain ID
pub static DW_MSI_DOMAINS: Lazy<Mutex<BTreeMap<u8, DwMsiDomain>>> =
    Lazy::new(|| Mutex::new(BTreeMap::new()));

/// Initialize DW MSI domain for a given domain ID
pub fn init_dwc_msi_domain(domain_id: u8, irq: Phys<SpiId>) -> HvResult<()> {
    let domain = DwMsiDomain::new(irq)?;
    let doorbell_paddr = domain.doorbell_paddr();
    DW_MSI_DOMAINS.lock().insert(domain_id, domain);
    enable_spi(irq);
    info!(
        "Initialized DW MSI domain {} with doorbell at {:#x}, irq {}",
        domain_id, doorbell_paddr, irq
    );
    Ok(())
}

/// Get mutable reference to a DW MSI domain
pub fn get_dwc_msi_domain_mut(
    domain_id: u8,
) -> Option<spin::MutexGuard<'static, BTreeMap<u8, DwMsiDomain>>> {
    let domains = DW_MSI_DOMAINS.lock();
    if domains.contains_key(&domain_id) {
        drop(domains);
        Some(DW_MSI_DOMAINS.lock())
    } else {
        None
    }
}

/// Get the doorbell physical address for a specific domain
/// Returns 0 if domain not found
pub fn get_domain_doorbell_paddr(domain_id: u8) -> u64 {
    let domains = DW_MSI_DOMAINS.lock();
    domains
        .get(&domain_id)
        .map(|domain| domain.doorbell_paddr())
        .unwrap_or(0)
}

/// Get the shared hardware MSI IRQ for a specific domain
/// Returns None if domain not found
pub fn get_domain_msi_irq(domain_id: u8) -> Option<Phys<SpiId>> {
    let domains = DW_MSI_DOMAINS.lock();
    domains.get(&domain_id).map(|domain| domain.irq)
}

/// Check whether an IRQ is used as a shared DWC MSI hardware interrupt
pub fn is_dwc_msi_irq(irq: Phys<SpiId>) -> bool {
    let domains = DW_MSI_DOMAINS.lock();
    domains.values().any(|domain| domain.irq == irq)
}

/// Check whether an IRQ matches any configured DWC MSI hardware interrupt.
pub fn is_dwc_msi_hwirq(irq: Phys<SpiId>) -> bool {
    is_dwc_msi_irq(irq)
}

/// Return all domain IDs that share the specified DWC MSI hardware IRQ.
pub fn get_domains_by_irq(irq: Phys<SpiId>) -> Vec<u8> {
    let domains = DW_MSI_DOMAINS.lock();
    domains
        .iter()
        .filter_map(|(domain_id, domain)| {
            if domain.irq == irq {
                Some(*domain_id)
            } else {
                None
            }
        })
        .collect()
}

/// Find bit ownership for a specific domain and hardware MSI bit.
pub fn get_domain_owner_by_hwirq_bit(domain_id: u8, hwbit: u32) -> Option<DwMsiBitOwner> {
    let domains = DW_MSI_DOMAINS.lock();
    domains
        .get(&domain_id)
        .and_then(|domain| domain.find_owner_by_hwbit(hwbit))
}

#[cfg(all(dwc_pcie, dwc_msi))]
fn get_domain_dbi_base(domain_id: u8) -> Option<usize> {
    let ecam_base = crate::platform::ROOT_PCI_CONFIG
        .iter()
        .find(|cfg| cfg.domain == domain_id)
        .map(|cfg| cfg.ecam_base)?;

    crate::platform::ROOT_DWC_ATU_CONFIG
        .iter()
        .find(|cfg| cfg.ecam_base == ecam_base)
        .map(|cfg| cfg.dbi_base as usize)
}

#[cfg(all(dwc_pcie, dwc_msi))]
fn first_set_bit(mask: u32) -> Option<u32> {
    if mask == 0 {
        None
    } else {
        Some(mask.trailing_zeros())
    }
}

#[cfg(all(dwc_pcie, dwc_msi))]
fn find_target_cpu(domain_id: u8, irq_bit: usize) -> Option<usize> {
    get_domain_owner_by_hwirq_bit(domain_id, irq_bit as u32).map(|owner| owner.target_cpu)
}

#[cfg(all(dwc_pcie, dwc_msi))]
fn dwc_msi_pending_irq_bit(domain_id: u8) -> Option<u32> {
    let dbi_base = get_domain_dbi_base(domain_id)?;
    let read = |reg| unsafe { core::ptr::read_volatile((dbi_base + reg) as *const u32) };
    // Skip bits that do not assert the SPI.
    first_set_bit(
        read(PCIE_MSI_INTR0_STATUS) & read(PCIE_MSI_INTR0_ENABLE) & !read(PCIE_MSI_INTR0_MASK),
    )
}

#[cfg(all(dwc_pcie, dwc_msi))]
pub fn get_domain_id_by_irq(irq: Phys<SpiId>) -> Option<u8> {
    let domains = DW_MSI_DOMAINS.lock();
    domains.iter().find_map(|(domain_id, domain)| {
        if domain.irq == irq {
            Some(*domain_id)
        } else {
            None
        }
    })
}

/// Returns `false` when no guest will deactivate the physical SPI.
#[cfg(all(dwc_pcie, dwc_msi))]
pub fn dwc_msi_transfer_and_inject(domain_id: u8, irq_id: Phys<SpiId>) -> bool {
    if let Some(irq_bit) = dwc_msi_pending_irq_bit(domain_id) {
        if let Some(target_cpu) = find_target_cpu(domain_id, irq_bit as usize) {
            if target_cpu == 0 {
                inject_irq(Injection::hardware(irq_id.into()));
                return true;
            }
            let irq = GuestEdge::HwSpi {
                vid: Virt::new(irq_id.get()),
                pid: irq_id,
            };
            if post_guest_irq(target_cpu, GuestIrq::Edge(irq)) {
                return true;
            }
        } else {
            error!("No target cpu found for DWC msi irq bit {}!", irq_bit);
        }
        quiesce_msi_bits(domain_id, 1 << irq_bit);
    } else {
        error!("No pending DWC msi irq found!");
    }
    false
}

pub fn release_zone_dwc_msi(zone_id: usize) {
    let owners: Vec<_> = DW_MSI_DOMAINS
        .lock()
        .iter()
        .flat_map(|(id, domain)| domain.bit_owners.iter().map(|owner| (*id, *owner)))
        .filter(|(_, owner)| owner.zone_id == zone_id)
        .collect();
    for (domain_id, owner) in owners {
        quiesce_msi_bits(domain_id, owner.hwbit_mask());
    }
    for domain in DW_MSI_DOMAINS.lock().values_mut() {
        domain.bit_owners.retain(|owner| owner.zone_id != zone_id);
    }
}

pub fn update_msi_bits(domain_id: u8, reg: usize, bits: u32, value: u32) {
    let Some(dbi_base) = get_domain_dbi_base(domain_id) else {
        return;
    };
    let reg = (dbi_base + reg) as *mut u32;
    // Serialize the read-modify-write between zones.
    let _domains = DW_MSI_DOMAINS.lock();
    unsafe { reg.write_volatile((reg.read_volatile() & !bits) | (value & bits)) };
}

/// DWC MSI SPIs in 32-bit GICD register `word`.
pub fn dwc_msi_spi_mask(word: usize) -> u32 {
    DW_MSI_DOMAINS
        .lock()
        .values()
        .map(|domain| domain.irq.index())
        .filter(|irq| irq / 32 == word)
        .fold(0, |mask, irq| mask | 1 << (irq % 32))
}

// Disable and drop MSIs that no guest will handle.
fn quiesce_msi_bits(domain_id: u8, bits: u32) {
    update_msi_bits(domain_id, PCIE_MSI_INTR0_ENABLE, bits, 0);
    if let Some(dbi_base) = get_domain_dbi_base(domain_id) {
        unsafe { ((dbi_base + PCIE_MSI_INTR0_STATUS) as *mut u32).write_volatile(bits) };
    }
}

fn msi_bit_mask(start: u32, num: u32) -> u32 {
    (((1u64 << num) - 1) << start) as u32
}
