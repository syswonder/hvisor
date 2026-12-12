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

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use hvisor_virtio_core::mmio::{reg, INT_CONFIG, INT_VRING, MMIO_MAGIC_VALUE};
use hvisor_virtio_core::pci::common_cfg;
use hvisor_virtio_core::queue::{
    VringDesc, VringUsedElem, VRING_DESC_F_INDIRECT, VRING_DESC_F_NEXT, VRING_DESC_F_WRITE,
};
use hvisor_virtio_core::{
    device_id, feature, DeviceStatus, DmaAccess, FeatureSet, GuestMemory, MmioIrqSink,
    MmioTransport, NotifyData, PciIrqSink, PciTransport, ShmRegion, VirtQueue, VirtioDevice,
    VirtioError, VirtioTransportHandle, ZoneInstance, ZoneMemRegion, ZoneMemoryTable,
};

struct MockIrqSink {
    asserts: AtomicU32,
    deasserts: AtomicU32,
}

impl MockIrqSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            asserts: AtomicU32::new(0),
            deasserts: AtomicU32::new(0),
        })
    }
}

impl MmioIrqSink for MockIrqSink {
    fn assert_irq(&self, _zone_id: u32, _irq_id: u32) {
        self.asserts.fetch_add(1, Ordering::AcqRel);
    }
    fn deassert_irq(&self, _zone_id: u32, _irq_id: u32) {
        self.deasserts.fetch_add(1, Ordering::AcqRel);
    }
}

/// Minimal transport-independent echo device: copies readable bytes into writable buffers.
struct EchoDevice {
    features: FeatureSet,
    config_bytes: [u8; 8],
    handle: Option<Arc<dyn VirtioTransportHandle>>,
    queues: Vec<VirtQueue>,
    reset_count: u32,
    queue_resets: u32,
}

impl EchoDevice {
    fn new(features: FeatureSet) -> Self {
        Self {
            features,
            config_bytes: [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88],
            handle: None,
            queues: Vec::new(),
            reset_count: 0,
            queue_resets: 0,
        }
    }
}

impl VirtioDevice for EchoDevice {
    fn device_id(&self) -> u32 {
        device_id::CONSOLE
    }
    fn num_queues(&self) -> u16 {
        2
    }
    fn queue_max_size(&self, _queue_index: u16) -> u16 {
        16
    }
    fn device_features(&self) -> FeatureSet {
        self.features
    }
    fn read_config(&self, offset: u64, data: &mut [u8]) {
        let start = offset as usize;
        for (i, b) in data.iter_mut().enumerate() {
            *b = self.config_bytes.get(start + i).copied().unwrap_or(0);
        }
    }
    fn shm_region(&self, id: u8) -> Option<ShmRegion> {
        if id == 0 {
            Some(ShmRegion {
                id: 0,
                base: 0x0001_2000_0000,
                len: 0x0040_0000,
            })
        } else {
            None
        }
    }
    fn activate(
        &mut self,
        handle: Arc<dyn VirtioTransportHandle>,
        queues: Vec<VirtQueue>,
    ) -> Result<(), VirtioError> {
        self.handle = Some(handle);
        self.queues = queues;
        Ok(())
    }
    fn notify_queue(&mut self, queue_index: u16, _data: NotifyData) -> Result<(), VirtioError> {
        let handle = self
            .handle
            .as_ref()
            .ok_or(VirtioError::DeviceState("not activated"))?
            .clone();
        let q = self
            .queues
            .get_mut(queue_index as usize)
            .ok_or(VirtioError::InvalidQueue(queue_index))?;
        let mem = handle.guest_memory();
        let inst = handle.zone_instance();
        let dev_id = handle.device_instance_id();

        while let Some(chain) = q.pop_chain(mem, inst, dev_id)? {
            let mut payload = Vec::new();
            for seg in &chain.readable {
                let slice =
                    mem.acquire_dma(inst, dev_id, seg.addr, seg.len as usize, DmaAccess::Read)?;
                payload.extend_from_slice(slice.as_slice());
            }
            let mut written = 0usize;
            for seg in &chain.writable {
                let mut slice =
                    mem.acquire_dma(inst, dev_id, seg.addr, seg.len as usize, DmaAccess::Write)?;
                let remain = payload.len().saturating_sub(written);
                let copy_len = remain.min(slice.len());
                slice.as_mut_slice()[..copy_len]
                    .copy_from_slice(&payload[written..written + copy_len]);
                written += copy_len;
            }
            if q.push_used(mem, inst, dev_id, chain.head_index, written as u32)? {
                handle.signal_used(queue_index);
            }
        }
        Ok(())
    }
    fn reset_queue(&mut self, queue_index: u16) -> Result<(), VirtioError> {
        let q = self
            .queues
            .get_mut(queue_index as usize)
            .ok_or(VirtioError::InvalidQueue(queue_index))?;
        q.reset();
        self.queue_resets += 1;
        Ok(())
    }
    fn reset(&mut self) {
        self.queues.clear();
        self.handle = None;
        self.reset_count += 1;
    }
}

fn setup_guest_ram(
    inst: ZoneInstance,
    base_gpa: u64,
    size: usize,
) -> (Vec<u8>, Arc<ZoneMemoryTable>) {
    let mut buf = vec![0u8; size];
    let table = Arc::new(ZoneMemoryTable::new());
    table
        .register_zone(
            inst,
            vec![ZoneMemRegion {
                guest_ipa: base_gpa,
                host_addr: buf.as_mut_ptr() as usize,
                len: size as u64,
            }],
        )
        .unwrap();
    (buf, table)
}

fn activate_mmio_echo(mmio: &mut MmioTransport, base_gpa: u64, features: FeatureSet) {
    assert_eq!(mmio.read(reg::MAGIC_VALUE, 4) as u32, MMIO_MAGIC_VALUE);
    assert_eq!(mmio.read(reg::VERSION, 4), 2);
    assert_eq!(mmio.read(reg::DEVICE_ID, 4) as u32, device_id::CONSOLE);

    mmio.write(reg::STATUS, DeviceStatus::ACKNOWLEDGE as u64, 4)
        .unwrap();
    mmio.write(
        reg::STATUS,
        (DeviceStatus::ACKNOWLEDGE | DeviceStatus::DRIVER) as u64,
        4,
    )
    .unwrap();

    for bank in 0..4u32 {
        mmio.write(reg::DRIVER_FEATURES_SEL, bank as u64, 4)
            .unwrap();
        mmio.write(reg::DRIVER_FEATURES, features.bank(bank) as u64, 4)
            .unwrap();
    }

    let feat_ok =
        (DeviceStatus::ACKNOWLEDGE | DeviceStatus::DRIVER | DeviceStatus::FEATURES_OK) as u64;
    mmio.write(reg::STATUS, feat_ok, 4).unwrap();
    assert!(mmio.status().contains(DeviceStatus::FEATURES_OK));

    // Configure queue 0 at base_gpa + 0x0000 (desc), +0x1000 (avail), +0x2000 (used)
    mmio.write(reg::QUEUE_SEL, 0, 4).unwrap();
    mmio.write(reg::QUEUE_NUM, 8, 4).unwrap();
    mmio.write(reg::QUEUE_DESC_LOW, base_gpa, 4).unwrap();
    mmio.write(reg::QUEUE_DESC_HIGH, base_gpa >> 32, 4).unwrap();
    mmio.write(reg::QUEUE_DRIVER_LOW, base_gpa + 0x1000, 4)
        .unwrap();
    mmio.write(reg::QUEUE_DRIVER_HIGH, (base_gpa + 0x1000) >> 32, 4)
        .unwrap();
    mmio.write(reg::QUEUE_DEVICE_LOW, base_gpa + 0x2000, 4)
        .unwrap();
    mmio.write(reg::QUEUE_DEVICE_HIGH, (base_gpa + 0x2000) >> 32, 4)
        .unwrap();
    mmio.write(reg::QUEUE_READY, 1, 4).unwrap();

    mmio.write(reg::STATUS, feat_ok | DeviceStatus::DRIVER_OK as u64, 4)
        .unwrap();
}

#[test]
fn mmio_feature_negotiation_128bit_and_rejection() {
    let inst = ZoneInstance::new(1, 1);
    let (_buf, mem) = setup_guest_ram(inst, 0x5000_0000, 0x10000);
    let irq = MockIrqSink::new();
    // Offer bit 32 (VERSION_1) and high bit 70 (bank 2, bit 6)
    let offered = FeatureSet::EMPTY.with_bit(feature::VERSION_1).with_bit(70);
    let mut mmio = MmioTransport::new(Box::new(EchoDevice::new(offered)), inst, 0, 76, irq, mem);

    mmio.write(reg::DEVICE_FEATURES_SEL, 2, 4).unwrap();
    assert_eq!(mmio.read(reg::DEVICE_FEATURES, 4) as u32, 1 << (70 - 64));

    // Reject unoffered feature bit 99
    mmio.write(reg::DRIVER_FEATURES_SEL, 3, 4).unwrap();
    mmio.write(reg::DRIVER_FEATURES, 1 << (99 - 96), 4).unwrap();
    mmio.write(
        reg::STATUS,
        (DeviceStatus::ACKNOWLEDGE | DeviceStatus::DRIVER | DeviceStatus::FEATURES_OK) as u64,
        4,
    )
    .unwrap();
    assert!(!mmio.status().contains(DeviceStatus::FEATURES_OK));
}

#[test]
fn mmio_split_virtqueue_echo_and_indirect_and_shm() {
    let inst = ZoneInstance::new(1, 1);
    let base = 0x5000_0000u64;
    let (mut buf, mem) = setup_guest_ram(inst, base, 0x10000);
    let irq = MockIrqSink::new();
    let offered = FeatureSet::EMPTY
        .with_bit(feature::VERSION_1)
        .with_bit(feature::RING_INDIRECT_DESC)
        .with_bit(feature::RING_RESET);
    let mut mmio = MmioTransport::new(
        Box::new(EchoDevice::new(offered)),
        inst,
        0,
        76,
        irq.clone(),
        mem.clone(),
    );
    activate_mmio_echo(&mut mmio, base, offered);

    // Verify SHM region 0 and missing region 1
    mmio.write(reg::SHM_SEL, 0, 4).unwrap();
    let shm_len = mmio.read(reg::SHM_LEN_LOW, 4) | (mmio.read(reg::SHM_LEN_HIGH, 4) << 32);
    let shm_base = mmio.read(reg::SHM_BASE_LOW, 4) | (mmio.read(reg::SHM_BASE_HIGH, 4) << 32);
    assert_eq!(shm_len, 0x0040_0000);
    assert_eq!(shm_base, 0x0001_2000_0000);
    mmio.write(reg::SHM_SEL, 1, 4).unwrap();
    assert_eq!(mmio.read(reg::SHM_LEN_LOW, 4), u32::MAX as u64);

    // Build chained descriptors 0 (read "hello") -> 1 (write dst)
    let src_off = 0x4000usize;
    let dst_off = 0x5000usize;
    buf[src_off..src_off + 5].copy_from_slice(b"hello");

    let d0 = VringDesc {
        addr: (base + src_off as u64).to_le(),
        len: 5u32.to_le(),
        flags: VRING_DESC_F_NEXT.to_le(),
        next: 1u16.to_le(),
    };
    let d1 = VringDesc {
        addr: (base + dst_off as u64).to_le(),
        len: 16u32.to_le(),
        flags: VRING_DESC_F_WRITE.to_le(),
        next: 0,
    };
    unsafe {
        core::ptr::write_unaligned(buf.as_mut_ptr() as *mut VringDesc, d0);
        core::ptr::write_unaligned(
            buf.as_mut_ptr().add(core::mem::size_of::<VringDesc>()) as *mut VringDesc,
            d1,
        );
        // avail.ring[0] = 0, avail.idx = 1
        core::ptr::write_unaligned(buf.as_mut_ptr().add(0x1004) as *mut u16, 0u16.to_le());
        core::ptr::write_unaligned(buf.as_mut_ptr().add(0x1002) as *mut u16, 1u16.to_le());
    }

    mmio.write(reg::QUEUE_NOTIFY, 0, 4).unwrap();
    assert_eq!(&buf[dst_off..dst_off + 5], b"hello");
    assert_eq!(mmio.read(reg::INTERRUPT_STATUS, 4) as u32, INT_VRING);
    assert_eq!(irq.asserts.load(Ordering::Acquire), 1);

    let used_idx = unsafe { core::ptr::read_unaligned(buf.as_ptr().add(0x2002) as *const u16) };
    let used_elem =
        unsafe { core::ptr::read_unaligned(buf.as_ptr().add(0x2004) as *const VringUsedElem) };
    assert_eq!(u16::from_le(used_idx), 1);
    assert_eq!(u32::from_le(used_elem.id), 0);
    assert_eq!(u32::from_le(used_elem.len), 5);

    mmio.write(reg::INTERRUPT_ACK, INT_VRING as u64, 4).unwrap();
    assert_eq!(mmio.read(reg::INTERRUPT_STATUS, 4), 0);
    assert_eq!(irq.deasserts.load(Ordering::Acquire), 1);

    // Test indirect descriptor table at 0x6000
    let ind_off = 0x6000usize;
    buf[src_off + 16..src_off + 21].copy_from_slice(b"world");
    let ind0 = VringDesc {
        addr: (base + src_off as u64 + 16).to_le(),
        len: 5u32.to_le(),
        flags: VRING_DESC_F_NEXT.to_le(),
        next: 1u16.to_le(),
    };
    let ind1 = VringDesc {
        addr: (base + dst_off as u64 + 16).to_le(),
        len: 8u32.to_le(),
        flags: VRING_DESC_F_WRITE.to_le(),
        next: 0,
    };
    let head_ind = VringDesc {
        addr: (base + ind_off as u64).to_le(),
        len: (2 * core::mem::size_of::<VringDesc>() as u32).to_le(),
        flags: VRING_DESC_F_INDIRECT.to_le(),
        next: 0,
    };
    unsafe {
        core::ptr::write_unaligned(buf.as_mut_ptr().add(ind_off) as *mut VringDesc, ind0);
        core::ptr::write_unaligned(
            buf.as_mut_ptr()
                .add(ind_off + core::mem::size_of::<VringDesc>()) as *mut VringDesc,
            ind1,
        );
        core::ptr::write_unaligned(
            buf.as_mut_ptr().add(2 * core::mem::size_of::<VringDesc>()) as *mut VringDesc,
            head_ind,
        );
        core::ptr::write_unaligned(buf.as_mut_ptr().add(0x1006) as *mut u16, 2u16.to_le());
        core::ptr::write_unaligned(buf.as_mut_ptr().add(0x1002) as *mut u16, 2u16.to_le());
    }
    mmio.write(reg::QUEUE_NOTIFY, 0, 4).unwrap();
    assert_eq!(&buf[dst_off + 16..dst_off + 21], b"world");

    // Test VIRTIO_F_RING_RESET selective queue reset
    mmio.write(reg::QUEUE_SEL, 0, 4).unwrap();
    mmio.write(reg::QUEUE_RESET, 1, 4).unwrap();
    assert_eq!(mmio.read(reg::QUEUE_RESET, 4), 0);
    assert_eq!(mmio.read(reg::QUEUE_READY, 4), 0);
}

#[test]
fn bad_descriptor_triggers_device_needs_reset_and_config_generation() {
    let inst = ZoneInstance::new(1, 1);
    let base = 0x5000_0000u64;
    let (mut buf, mem) = setup_guest_ram(inst, base, 0x10000);
    let irq = MockIrqSink::new();
    let offered = FeatureSet::EMPTY.with_bit(feature::VERSION_1);
    let mut mmio = MmioTransport::new(Box::new(EchoDevice::new(offered)), inst, 0, 76, irq, mem);
    activate_mmio_echo(&mut mmio, base, offered);
    assert_eq!(mmio.config_generation(), 0);

    // Create a cyclic descriptor 0 -> 0
    let cyclic = VringDesc {
        addr: (base + 0x4000).to_le(),
        len: 4u32.to_le(),
        flags: VRING_DESC_F_NEXT.to_le(),
        next: 0,
    };
    unsafe {
        core::ptr::write_unaligned(buf.as_mut_ptr() as *mut VringDesc, cyclic);
        core::ptr::write_unaligned(buf.as_mut_ptr().add(0x1004) as *mut u16, 0u16.to_le());
        core::ptr::write_unaligned(buf.as_mut_ptr().add(0x1002) as *mut u16, 1u16.to_le());
    }

    let err = mmio.write(reg::QUEUE_NOTIFY, 0, 4).unwrap_err();
    assert!(matches!(err, VirtioError::InvalidDescriptor(_)));
    assert!(mmio.status().contains(DeviceStatus::DEVICE_NEEDS_RESET));
    assert_eq!(mmio.config_generation(), 1);
    assert_ne!(mmio.read(reg::INTERRUPT_STATUS, 4) as u32 & INT_CONFIG, 0);
}

#[test]
fn zone_instance_aba_protection_and_per_zone_drain_isolation() {
    let mut z1_buf = vec![0u8; 4096];
    let mut z2_buf = vec![0u8; 4096];
    let table = Arc::new(ZoneMemoryTable::new());

    let z1_gen1 = ZoneInstance::new(1, 1);
    let z2_gen1 = ZoneInstance::new(2, 1);
    table
        .register_zone(
            z1_gen1,
            vec![ZoneMemRegion {
                guest_ipa: 0x5000_0000,
                host_addr: z1_buf.as_mut_ptr() as usize,
                len: 4096,
            }],
        )
        .unwrap();
    table
        .register_zone(
            z2_gen1,
            vec![ZoneMemRegion {
                guest_ipa: 0x6000_0000,
                host_addr: z2_buf.as_mut_ptr() as usize,
                len: 4096,
            }],
        )
        .unwrap();

    // Hold an in-flight DMA lease on zone 1
    let z1_dma = table
        .acquire_dma(z1_gen1, 0, 0x5000_0000, 64, DmaAccess::Write)
        .unwrap();

    let table_bg = Arc::clone(&table);
    let drainer = thread::spawn(move || table_bg.drain_and_remove(z1_gen1, Duration::from_secs(2)));

    // Wait briefly until zone 1 is marked stopping; zone 2 must remain unaffected
    thread::sleep(Duration::from_millis(20));
    assert!(matches!(
        table.acquire_dma(z1_gen1, 0, 0x5000_0000, 64, DmaAccess::Read),
        Err(VirtioError::ZoneStopping {
            zone_id: 1,
            generation: 1
        })
    ));
    let z2_dma = table
        .acquire_dma(z2_gen1, 0, 0x6000_0000, 64, DmaAccess::Read)
        .expect("draining zone 1 must not block zone 2");
    drop(z2_dma);

    // Releasing zone 1 lease lets drain finish cleanly
    drop(z1_dma);
    drainer.join().unwrap().unwrap();

    // Restart zone 1 with generation 2 on the same zone_id and IPA
    let z1_gen2 = ZoneInstance::new(1, 2);
    table
        .register_zone(
            z1_gen2,
            vec![ZoneMemRegion {
                guest_ipa: 0x5000_0000,
                host_addr: z1_buf.as_mut_ptr() as usize,
                len: 4096,
            }],
        )
        .unwrap();

    // Late access carrying stale (zone_id=1, gen=1) is rejected
    assert!(matches!(
        table.acquire_dma(z1_gen1, 0, 0x5000_0000, 64, DmaAccess::Write),
        Err(VirtioError::StaleZoneInstance {
            zone_id: 1,
            generation: 1
        })
    ));
    // New generation succeeds
    assert!(table
        .acquire_dma(z1_gen2, 0, 0x5000_0000, 64, DmaAccess::Write)
        .is_ok());
}

struct MockPciIrqSink {
    last_msix: AtomicU32,
    msix_count: AtomicU32,
}

impl MockPciIrqSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            last_msix: AtomicU32::new(u32::MAX),
            msix_count: AtomicU32::new(0),
        })
    }
}

impl PciIrqSink for MockPciIrqSink {
    fn signal_msix(&self, _inst: ZoneInstance, _dev_id: u32, vector: u16) {
        self.last_msix.store(vector as u32, Ordering::Release);
        self.msix_count.fetch_add(1, Ordering::AcqRel);
    }
}

#[test]
fn pci_transport_reuses_same_device_with_msix_and_queue_reset() {
    let inst = ZoneInstance::new(1, 3);
    let base = 0x5000_0000u64;
    let (mut buf, mem) = setup_guest_ram(inst, base, 0x10000);
    let irq = MockPciIrqSink::new();
    let offered = FeatureSet::EMPTY
        .with_bit(feature::VERSION_1)
        .with_bit(feature::RING_RESET);
    let mut pci = PciTransport::new(
        Box::new(EchoDevice::new(offered)),
        inst,
        7,
        irq.clone(),
        mem,
    );

    assert_eq!(pci.read_common_cfg(common_cfg::NUM_QUEUES), 2);
    pci.write_common_cfg(common_cfg::DEVICE_STATUS, DeviceStatus::ACKNOWLEDGE as u64)
        .unwrap();
    pci.write_common_cfg(
        common_cfg::DEVICE_STATUS,
        (DeviceStatus::ACKNOWLEDGE | DeviceStatus::DRIVER) as u64,
    )
    .unwrap();
    pci.write_common_cfg(common_cfg::DRIVER_FEATURE_SELECT, 1)
        .unwrap();
    pci.write_common_cfg(common_cfg::DRIVER_FEATURE, offered.bank(1) as u64)
        .unwrap();
    let feat_ok =
        (DeviceStatus::ACKNOWLEDGE | DeviceStatus::DRIVER | DeviceStatus::FEATURES_OK) as u64;
    pci.write_common_cfg(common_cfg::DEVICE_STATUS, feat_ok)
        .unwrap();
    assert!(pci.status().contains(DeviceStatus::FEATURES_OK));

    pci.write_common_cfg(common_cfg::CONFIG_MSIX_VECTOR, 0)
        .unwrap();
    pci.write_common_cfg(common_cfg::QUEUE_SELECT, 0).unwrap();
    pci.write_common_cfg(common_cfg::QUEUE_SIZE, 8).unwrap();
    pci.write_common_cfg(common_cfg::QUEUE_MSIX_VECTOR, 3)
        .unwrap();
    pci.write_common_cfg(common_cfg::QUEUE_DESC_LO, base)
        .unwrap();
    pci.write_common_cfg(common_cfg::QUEUE_DESC_HI, base >> 32)
        .unwrap();
    pci.write_common_cfg(common_cfg::QUEUE_DRIVER_LO, base + 0x1000)
        .unwrap();
    pci.write_common_cfg(common_cfg::QUEUE_DRIVER_HI, (base + 0x1000) >> 32)
        .unwrap();
    pci.write_common_cfg(common_cfg::QUEUE_DEVICE_LO, base + 0x2000)
        .unwrap();
    pci.write_common_cfg(common_cfg::QUEUE_DEVICE_HI, (base + 0x2000) >> 32)
        .unwrap();
    pci.write_common_cfg(common_cfg::QUEUE_ENABLE, 1).unwrap();
    pci.write_common_cfg(
        common_cfg::DEVICE_STATUS,
        feat_ok | DeviceStatus::DRIVER_OK as u64,
    )
    .unwrap();

    let src_off = 0x4000usize;
    let dst_off = 0x5000usize;
    buf[src_off..src_off + 7].copy_from_slice(b"pci-ok!");
    let d0 = VringDesc {
        addr: (base + src_off as u64).to_le(),
        len: 7u32.to_le(),
        flags: VRING_DESC_F_NEXT.to_le(),
        next: 1u16.to_le(),
    };
    let d1 = VringDesc {
        addr: (base + dst_off as u64).to_le(),
        len: 16u32.to_le(),
        flags: VRING_DESC_F_WRITE.to_le(),
        next: 0,
    };
    unsafe {
        core::ptr::write_unaligned(buf.as_mut_ptr() as *mut VringDesc, d0);
        core::ptr::write_unaligned(
            buf.as_mut_ptr().add(core::mem::size_of::<VringDesc>()) as *mut VringDesc,
            d1,
        );
        core::ptr::write_unaligned(buf.as_mut_ptr().add(0x1004) as *mut u16, 0u16.to_le());
        core::ptr::write_unaligned(buf.as_mut_ptr().add(0x1002) as *mut u16, 1u16.to_le());
    }

    pci.notify_queue(0, 0).unwrap();
    assert_eq!(&buf[dst_off..dst_off + 7], b"pci-ok!");
    assert_eq!(irq.msix_count.load(Ordering::Acquire), 1);
    assert_eq!(irq.last_msix.load(Ordering::Acquire), 3);

    // Test selective queue reset via PCI common_cfg.queue_reset
    pci.write_common_cfg(common_cfg::QUEUE_SELECT, 0).unwrap();
    pci.write_common_cfg(common_cfg::QUEUE_RESET, 1).unwrap();
    assert_eq!(pci.read_common_cfg(common_cfg::QUEUE_RESET), 0);
    assert_eq!(pci.read_common_cfg(common_cfg::QUEUE_ENABLE), 0);
}
