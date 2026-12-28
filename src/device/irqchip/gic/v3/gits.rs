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
use core::ptr;

use super::lpi::{slot_to_pintid, PtLpiOwner, PtLpiRegistry};
use crate::device::irqchip::gic::v3::msix_backend::msix_intercept_its;
use crate::device::irqchip::{LpiId, Virt};
use crate::pci::vpci_dev::VpciDevType;
use crate::{
    consts::MAX_ZONE_NUM, cpu_data::this_zone, device::irqchip::gic::v3::gicr::enable_one_lpi,
    memory::Frame, pci::pci_struct::Bdf, zone::ZoneInner,
};
use alloc::{sync::Arc, vec::Vec};
use bit_field::BitField;
use spin::{mutex::Mutex, Once, RwLock};

use super::host_gits_base;

pub const GITS_CTRL: usize = 0x0000; // enable / disable
pub const GITS_IIDR: usize = 0x0004; // read-only
pub const GITS_TYPER: usize = 0x0008; // read-only
pub const GITS_MPAMIDR: usize = 0x0010; // read-only
pub const GITS_PARTIDR: usize = 0x0014; // supported MPAM sizes
pub const GITS_MPIDR: usize = 0x0018; // read-only, its affinity
pub const GITS_STATUSR: usize = 0x0040; // error reporting
pub const GITS_UMSIR: usize = 0x0048; // unmapped msi
pub const GITS_CBASER: usize = 0x0080; // the addr of command queue
pub const GITS_CWRITER: usize = 0x0088; // rw, write an command to the cmdq, write this reg to tell hw
pub const GITS_CREADR: usize = 0x0090; // read-only, hardware changes it
pub const GITS_BASER: usize = 0x0100; // device table, itt, desc
pub const GITS_COLLECTION_BASER: usize = GITS_BASER + 0x8;
pub const GITS_TRANSLATOR: usize = 0x10000 + 0x0040; // to signal an interrupt, written by devices

pub const CMDQ_PAGE_SIZE: usize = 0x1000; // 4KB
pub const CMDQ_PAGES_NUM: usize = 16; // 16 pages, 64KB
pub const PER_CMD_BYTES: usize = 0x20;
pub const PER_CMD_QWORD: usize = PER_CMD_BYTES >> 3;

pub const ITS_CMD_MOVI: usize = 0x01;
pub const ITS_CMD_INT: usize = 0x03;
pub const ITS_CMD_CLEAR: usize = 0x04;
pub const ITS_CMD_SYNC: usize = 0x05;
pub const ITS_CMD_MAPD: usize = 0x08;
pub const ITS_CMD_MAPC: usize = 0x09;
pub const ITS_CMD_MAPTI: usize = 0x0a;
pub const ITS_CMD_MAPI: usize = 0x0b;
pub const ITS_CMD_INV: usize = 0x0c;
pub const ITS_CMD_INVALL: usize = 0x0d;
pub const ITS_CMD_DISCARD: usize = 0x0f;

fn ring_ptr_update(val: usize, page_num: usize) -> usize {
    let total_size = CMDQ_PAGE_SIZE * page_num;
    if val >= total_size {
        val - total_size
    } else {
        val
    }
}

// created by root linux, and make a virtual one to non root
pub struct DeviceTable {
    baser: usize,
    mask: usize,
    fix_val: usize,
}

impl DeviceTable {
    fn new() -> Self {
        let dt_baser_reg = host_gits_base() + GITS_BASER;
        let dt_baser = unsafe { ptr::read_volatile(dt_baser_reg as *mut u64) };
        let mask = 0x71f000000000000;
        let fix_val = dt_baser & mask;
        Self {
            baser: dt_baser as _,
            mask: mask as _,
            fix_val: fix_val as _,
        }
    }

    fn set_baser(&mut self, value: usize) {
        self.baser = (value & !self.mask) | self.fix_val;
    }

    fn read_baser(&self) -> usize {
        self.baser
    }
}

pub struct CollectionTable {
    baser: usize,
    mask: usize,
    fix_val: usize,
}

impl CollectionTable {
    fn new() -> Self {
        let ct_baser_reg = host_gits_base() + GITS_COLLECTION_BASER;
        let ct_baser = unsafe { ptr::read_volatile(ct_baser_reg as *mut u64) };
        let mask = 0x71f000000000000;
        let fix_val = ct_baser & mask;
        Self {
            baser: ct_baser as _,
            mask: mask as _,
            fix_val: fix_val as _,
        }
    }

    fn set_baser(&mut self, value: usize) {
        self.baser = (value & !self.mask) | self.fix_val;
    }

    fn read_baser(&self) -> usize {
        self.baser
    }
}

pub struct Cmdq {
    phy_addr: usize,
    readr: usize,
    writer: usize,
    frame: Frame,

    phy_base_list: [usize; MAX_ZONE_NUM], // the real phy addr for vm cmdq
    cbaser_list: [usize; MAX_ZONE_NUM],   // the v register for vm
    creadr_list: [usize; MAX_ZONE_NUM],
    cwriter_list: [usize; MAX_ZONE_NUM],
    cmdq_page_num: [usize; MAX_ZONE_NUM],

    pt_registry: PtLpiRegistry,
}

impl Cmdq {
    fn new() -> Self {
        let f = Frame::new_contiguous_with_base(
            CMDQ_PAGES_NUM,
            CMDQ_PAGES_NUM.trailing_zeros() as usize,
        )
        .unwrap();
        let r = Self {
            phy_addr: f.start_paddr(),
            readr: 0,
            writer: 0,
            frame: f,
            phy_base_list: [0; MAX_ZONE_NUM],
            cbaser_list: [0; MAX_ZONE_NUM],
            creadr_list: [0; MAX_ZONE_NUM],
            cwriter_list: [0; MAX_ZONE_NUM],
            cmdq_page_num: [0; MAX_ZONE_NUM],
            pt_registry: PtLpiRegistry::new(),
        };
        r.init_real_cbaser();
        r
    }

    fn reset_vm(&mut self, zone_id: usize) {
        assert!(zone_id < MAX_ZONE_NUM, "Invalid zone id!");
        self.cbaser_list[zone_id] = 0;
        self.creadr_list[zone_id] = 0;
        self.cwriter_list[zone_id] = 0;
        self.cmdq_page_num[zone_id] = 0;
        // Unmap the zone's passthrough devices in the physical ITS before
        // their LPI slots can be reused.
        for pdev in self.pt_registry.unmap_zone(zone_id) {
            let mut mapd = [0u64; PER_CMD_QWORD];
            mapd[0] = ITS_CMD_MAPD as u64 | (pdev as u64) << 32;
            self.write_host_cmd(mapd);
        }
        self.run_host_cmds();
        self.pt_registry.finish_unmap();
    }

    fn init_real_cbaser(&self) {
        let reg = host_gits_base() + GITS_CBASER;
        let writer = host_gits_base() + GITS_CWRITER;
        let mut val = 0xb800000000000400 | self.phy_addr;
        val = val | (CMDQ_PAGES_NUM - 1); // 16 contiguous 4KB pages
        let ctrl = host_gits_base() + GITS_CTRL;
        unsafe {
            let origin_ctrl = ptr::read_volatile(ctrl as *mut u32);
            ptr::write_volatile(ctrl as *mut u32, origin_ctrl & 0xfffffffeu32); // turn off, vm will turn on this ctrl
            ptr::write_volatile(reg as *mut u64, val as u64);
            ptr::write_volatile(writer as *mut u64, 0 as u64); // init cwriter
        }
    }

    fn set_cbaser(&mut self, zone_id: usize, value: usize) {
        assert!(zone_id < MAX_ZONE_NUM, "Invalid zone id!");
        self.cbaser_list[zone_id] = value;
        let gpa_base = value & 0xffffffffff000;
        unsafe {
            let _phy_base = match this_zone().read().gpm().page_table_query(gpa_base) {
                Ok(p) => self.phy_base_list[zone_id] = p.0,
                _ => {}
            };
        }
        self.cmdq_page_num[zone_id] = (value & 0xff) + 1; // get the page num
        debug!(
            "zone_id: {}, cmdq base: {:#x}, page num: {}",
            zone_id, self.phy_base_list[zone_id], self.cmdq_page_num[zone_id]
        );
    }

    fn read_baser(&self, zone_id: usize) -> usize {
        assert!(zone_id < MAX_ZONE_NUM, "Invalid zone id!");
        self.cbaser_list[zone_id]
    }

    fn set_cwriter(&mut self, zone_id: usize, value: usize) {
        assert!(zone_id < MAX_ZONE_NUM, "Invalid zone id!");
        if value == self.creadr_list[zone_id] {
            // if the off vmm gonna read is equal to the cwriter, it means that
            // the first write cmd is not sent to the hw, so we ignore it.
            debug!("ignore first write");
        } else {
            self.insert_cmd(zone_id, value);
        }

        self.cwriter_list[zone_id] = value;
    }

    fn read_cwriter(&mut self, zone_id: usize) -> usize {
        assert!(zone_id < MAX_ZONE_NUM, "Invalid zone id!");
        self.cwriter_list[zone_id]
    }

    fn read_creadr(&mut self, zone_id: usize) -> usize {
        assert!(zone_id < MAX_ZONE_NUM, "Invalid zone id!");
        self.creadr_list[zone_id]
    }

    fn update_creadr(&mut self, zone_id: usize, writer: usize) {
        assert!(zone_id < MAX_ZONE_NUM, "Invalid zone id!");
        self.creadr_list[zone_id] = writer;
    }

    fn insert_cmd(&mut self, zone_id: usize, writer: usize) {
        assert!(zone_id < MAX_ZONE_NUM, "Invalid zone id");

        let zone_addr = self.phy_base_list[zone_id];
        let origin_readr = self.creadr_list[zone_id];
        let vm_page_num = self.cmdq_page_num[zone_id];
        let vm_cmdq_size = CMDQ_PAGE_SIZE * vm_page_num;

        let cmd_size = if writer < origin_readr {
            (vm_cmdq_size - origin_readr) + writer
        } else {
            writer - origin_readr
        };
        let cmd_num = cmd_size / PER_CMD_BYTES;

        debug!("cmd size: {:#x}, cmd num: {:#x}", cmd_size, cmd_num);

        let mut vm_cmdq_addr = zone_addr + origin_readr;
        for _cmd_id in 0..cmd_num {
            let v = unsafe { ptr::read_volatile(vm_cmdq_addr as *mut [u64; PER_CMD_QWORD]) };
            if let Some(new_cmd) = self.analyze_cmd(v) {
                self.write_host_cmd(new_cmd);
            }
            vm_cmdq_addr += PER_CMD_BYTES;
            vm_cmdq_addr = ring_ptr_update(vm_cmdq_addr - zone_addr, vm_page_num) + zone_addr;
        }
        self.run_host_cmds();
        self.pt_registry.finish_unmap();
        self.update_creadr(zone_id, writer);
    }

    // Translate one guest command for the physical ITS; `None` drops it.
    fn analyze_cmd(&mut self, value: [u64; 4]) -> Option<[u64; 4]> {
        let cmd = CmdFields::parse(value);
        let mut new_cmd = value.clone();
        let binding = this_zone();
        let zone = binding.read();
        let ctx = CmdCtx::new(binding.id(), &zone, cmd.dev_id);

        // Commands of software-emulated devices stay off the physical ITS.
        // FIXME: `msix_intercept_its()` keeps one global mapping; give
        // virtio-pci a per-zone vITS table instead.
        if ctx.is_virtual && cmd.is_device_cmd() {
            intercept_virtual_cmd(&cmd);
            return None;
        }

        match cmd.code {
            ITS_CMD_MAPD => self.cmd_mapd(&cmd, &ctx, &zone, &mut new_cmd)?,
            ITS_CMD_MAPC => self.cmd_mapc(&cmd, &ctx, &mut new_cmd)?,
            ITS_CMD_MAPTI => self.cmd_mapti(&cmd, &ctx, &mut new_cmd)?,
            ITS_CMD_MAPI => self.cmd_mapi(&cmd, &ctx, &mut new_cmd)?,
            ITS_CMD_MOVI => self.cmd_movi(&cmd, &ctx, &mut new_cmd)?,
            ITS_CMD_DISCARD => self.cmd_discard(&cmd, &ctx, &mut new_cmd),
            ITS_CMD_CLEAR | ITS_CMD_INT | ITS_CMD_INV => {
                self.forward_device_cmd(&cmd, &ctx, &mut new_cmd)
            }
            ITS_CMD_SYNC => {
                debug!("SYNC cmd");
            }
            ITS_CMD_INVALL => {
                debug!("INVALL cmd");
            }
            _ => {
                debug!("other cmd, code: 0x{:x}", cmd.code);
            }
        }

        Some(new_cmd)
    }

    fn cmd_mapd(
        &mut self,
        cmd: &CmdFields,
        ctx: &CmdCtx,
        zone: &ZoneInner,
        new_cmd: &mut [u64; 4],
    ) -> Option<()> {
        new_cmd[0] = ctx.phys_cmd0(cmd);

        let itt_base = cmd.raw[2] & 0x000fffffffffff00; // the lowest 8 bits are zeros
        let Ok((phys_itt_base, ..)) = (unsafe { zone.gpm().page_table_query(itt_base as _) })
        else {
            warn!(
                "zone {}: dropping MAPD with unmapped ITT {:#x}",
                ctx.zone_id, itt_base
            );
            return None;
        };
        new_cmd[2] &= !0x000fffffffffff00u64;
        new_cmd[2] |= phys_itt_base as u64;
        if zone.vpci_bus().get(&ctx.vbdf).is_some() {
            let valid = cmd.raw[2].get_bit(63);
            let event_id_bits = cmd.raw[1].get_bits(0..5) as u32 + 1;
            self.pt_registry.map_device(
                ctx.zone_id,
                cmd.dev_id,
                valid.then_some((ctx.phys_id, event_id_bits)),
            );
        }
        debug!(
            "MAPD cmd, set ITT: {:#x} to vbdf {:#x}:{:#x}:{:#x}:{:#x} -> {:#x}:{:#x}:{:#x}:{:#x}",
            phys_itt_base,
            ctx.vbdf.domain,
            ctx.vbdf.bus,
            ctx.vbdf.device,
            ctx.vbdf.function,
            ctx.bdf.domain,
            ctx.bdf.bus,
            ctx.bdf.device,
            ctx.bdf.function
        );
        Some(())
    }

    fn cmd_mapc(&self, cmd: &CmdFields, ctx: &CmdCtx, new_cmd: &mut [u64; 4]) -> Option<()> {
        let icid = ctx.icid(cmd)?;
        set_cmd2_icid(&mut new_cmd[2], icid);
        let rd_base = (cmd.raw[2] >> 16) & 0x7ffffffff;
        debug!(
            "MAPC cmd, vicid {:#x} (icid {:#x}) -> redist {:#x}",
            cmd.vicid, icid, rd_base
        );
        Some(())
    }

    fn cmd_mapti(&mut self, cmd: &CmdFields, ctx: &CmdCtx, new_cmd: &mut [u64; 4]) -> Option<()> {
        new_cmd[0] = ctx.phys_cmd0(cmd);
        let icid = ctx.icid(cmd)?;
        set_cmd2_icid(&mut new_cmd[2], icid);
        self.map_passthrough_lpi(new_cmd, ctx.pt_owner(cmd), cmd.intid, cmd.vicid)?;
        debug!(
            "MAPTI cmd, for vbdf {:#x}:{:#x}:{:#x}:{:#x} -> {:#x}:{:#x}:{:#x}:{:#x}, event {:#x} -> vicid {:#x} (icid {:#x}) + intid {:#x}",
            ctx.vbdf.domain, ctx.vbdf.bus, ctx.vbdf.device, ctx.vbdf.function,
            ctx.bdf.domain, ctx.bdf.bus, ctx.bdf.device, ctx.bdf.function,
            cmd.event,
            cmd.vicid,
            icid,
            cmd.intid
        );
        Some(())
    }

    fn cmd_mapi(&mut self, cmd: &CmdFields, ctx: &CmdCtx, new_cmd: &mut [u64; 4]) -> Option<()> {
        new_cmd[0] = ctx.phys_cmd0(cmd);

        let icid = ctx.icid(cmd)?;
        set_cmd2_icid(&mut new_cmd[2], icid);
        self.map_passthrough_lpi(new_cmd, ctx.pt_owner(cmd), cmd.event, cmd.vicid)?;
        debug!(
            "MAPI cmd, for vbdf {:#x}:{:#x}:{:#x}:{:#x} -> {:#x}:{:#x}:{:#x}:{:#x}, event = intid = {:#x} -> vicid {:#x} (icid {:#x})",
            ctx.vbdf.domain, ctx.vbdf.bus, ctx.vbdf.device, ctx.vbdf.function,
            ctx.bdf.domain, ctx.bdf.bus, ctx.bdf.device, ctx.bdf.function,
            cmd.event,
            cmd.vicid,
            icid
        );
        Some(())
    }

    fn cmd_movi(&mut self, cmd: &CmdFields, ctx: &CmdCtx, new_cmd: &mut [u64; 4]) -> Option<()> {
        new_cmd[0] = ctx.phys_cmd0(cmd);

        let icid = ctx.icid(cmd)?;
        set_cmd2_icid(&mut new_cmd[2], icid);
        let event = cmd.event as u32;
        if let Some(slot) = self.pt_registry.find(ctx.zone_id, cmd.dev_id, event) {
            self.pt_registry.set_vicid(slot, cmd.vicid as usize);
        }
        debug!(
            "MOVI, for vbdf {:#x}:{:#x}:{:#x}:{:#x} -> {:#x}:{:#x}:{:#x}:{:#x}, new vicid({}) -> icid({})",
            ctx.vbdf.domain, ctx.vbdf.bus, ctx.vbdf.device, ctx.vbdf.function,
            ctx.bdf.domain, ctx.bdf.bus, ctx.bdf.device, ctx.bdf.function,
            cmd.vicid,
            icid
        );
        Some(())
    }

    fn cmd_discard(&mut self, cmd: &CmdFields, ctx: &CmdCtx, new_cmd: &mut [u64; 4]) {
        new_cmd[0] = ctx.phys_cmd0(cmd);
        let event = cmd.event as u32;
        if let Some(slot) = self.pt_registry.find(ctx.zone_id, cmd.dev_id, event) {
            self.pt_registry.unmap(slot);
        }
        debug!("DISCARD cmd");
    }

    // CLEAR, INT and INV only need the physical DeviceID.
    fn forward_device_cmd(&self, cmd: &CmdFields, ctx: &CmdCtx, new_cmd: &mut [u64; 4]) {
        new_cmd[0] = ctx.phys_cmd0(cmd);
        debug!("forward cmd {:#x}", cmd.code);
    }

    // Map one EventID of a passthrough device to a hvisor-allocated physical
    // LPI and rewrite the command as a MAPTI to that LPI. `None` drops it.
    fn map_passthrough_lpi(
        &mut self,
        cmd: &mut [u64; 4],
        owner: PtLpiOwner,
        vintid: u64,
        vicid: u64,
    ) -> Option<()> {
        let Some(vintid) = u32::try_from(vintid)
            .ok()
            .and_then(LpiId::new)
            .map(Virt::new)
        else {
            warn!(
                "zone {}: dropping mapping to non-LPI INTID {:#x}",
                owner.zone_id, vintid
            );
            return None;
        };
        let Some(slot) = self.pt_registry.map(owner, vintid, vicid as usize) else {
            warn!(
                "zone {}: dropping mapping of {:#x}",
                owner.zone_id,
                vintid.raw()
            );
            return None;
        };
        let pintid = slot_to_pintid(slot);
        cmd[0] = (cmd[0] & !0xff) | ITS_CMD_MAPTI as u64;
        cmd[1] = owner.event_id as u64 | (pintid.raw() as u64) << 32;
        enable_one_lpi(pintid);
        debug!("vINTID {:#x} -> pINTID {:#x}", vintid.raw(), pintid.raw());
        Some(())
    }

    // Queue one command; `run_host_cmds()` submits it.
    fn write_host_cmd(&mut self, cmd: [u64; PER_CMD_QWORD]) {
        let addr = self.phy_addr + self.writer;
        for (i, qword) in cmd.iter().enumerate() {
            unsafe { ptr::write_volatile((addr + i * 8) as *mut u64, *qword) };
        }
        self.writer = ring_ptr_update(self.writer + PER_CMD_BYTES, CMDQ_PAGES_NUM);
    }

    // Submit the queued commands and wait until the physical ITS has executed
    // them.
    fn run_host_cmds(&mut self) {
        if self.readr == self.writer {
            return;
        }
        let cwriter = host_gits_base() + GITS_CWRITER;
        let readr = host_gits_base() + GITS_CREADR;
        unsafe {
            ptr::write_volatile(cwriter as *mut u64, self.writer as _);
            loop {
                self.readr = (ptr::read_volatile(readr as *mut u64)) as usize; // hw readr
                if self.readr == self.writer {
                    debug!(
                        "readr={:#x}, writer={:#x}, its cmd end",
                        self.readr, self.writer
                    );
                    break;
                }
            }
        }
    }
}

// A guest ITS command. Each field is read from the bits it occupies in
// the commands that have it; a command uses only some of the fields,
// e.g. MAPD has no EventID or ICID, and MAPC no DeviceID.
struct CmdFields {
    raw: [u64; 4],
    code: usize,
    dev_id: u32,
    event: u64,
    intid: u64,
    vicid: u64,
}

impl CmdFields {
    fn parse(value: [u64; 4]) -> Self {
        Self {
            raw: value,
            code: (value[0] & 0xff) as usize,
            dev_id: (value[0] >> 32) as u32,
            event: value[1] & 0xffffffff,
            intid: value[1] >> 32,
            vicid: value[2] & 0xffff,
        }
    }

    fn is_device_cmd(&self) -> bool {
        matches!(
            self.code,
            ITS_CMD_MAPD
                | ITS_CMD_MAPTI
                | ITS_CMD_MAPI
                | ITS_CMD_MOVI
                | ITS_CMD_DISCARD
                | ITS_CMD_CLEAR
                | ITS_CMD_INT
                | ITS_CMD_INV
        )
    }
}

// The zone that issued the command, and the device the command's DeviceID
// refers to: the guest and physical BDF, the physical DeviceID, and whether
// the device is virtual rather than passthrough.
struct CmdCtx {
    zone_id: usize,
    cpuset_bitmap: u64,
    vbdf: Bdf,
    bdf: Bdf,
    is_virtual: bool,
    phys_id: u32,
}

impl CmdCtx {
    fn new(zone_id: usize, zone: &ZoneInner, dev_id: u32) -> Self {
        // vbdf -> bdf
        let domain = (dev_id >> 16) as u8;
        let vbus = ((dev_id >> 8) & 0xFF) as u8;
        let vdevice = ((dev_id >> 3) & 0x1F) as u8;
        let vfunction = (dev_id & 0x07) as u8;

        let vbdf = Bdf::new(domain, vbus, vdevice, vfunction);
        let (bdf, is_virtual) = match zone.vpci_bus().get(&vbdf) {
            Some(vdev) => (
                vdev.read().get_bdf(),
                vdev.get_dev_type() != VpciDevType::Physical,
            ),
            None => (
                Bdf {
                    domain,
                    bus: 0,
                    device: 0,
                    function: 0,
                },
                false,
            ),
        };

        let phys_id = ((bdf.domain as u32) << 16)
            | ((bdf.bus as u32) << 8)
            | ((bdf.device as u32) << 3)
            | (bdf.function as u32);

        Self {
            zone_id,
            cpuset_bitmap: zone.cpu_set().bitmap,
            vbdf,
            bdf,
            is_virtual,
            phys_id,
        }
    }

    // cmd[0] with the physical DeviceID, for
    // CLEAR DISCARD INT INV MAPD MAPI MAPTI MOVI.
    fn phys_cmd0(&self, cmd: &CmdFields) -> u64 {
        (cmd.raw[0] & 0xffffffff) | ((self.phys_id as u64) << 32)
    }

    fn icid(&self, cmd: &CmdFields) -> Option<u64> {
        let icid = vicid_to_icid(cmd.vicid, self.cpuset_bitmap);
        if icid.is_none() {
            warn!(
                "zone {}: dropping ITS command {:#x} with bad vICID {}",
                self.zone_id, cmd.code, cmd.vicid
            );
        }
        icid
    }

    fn pt_owner(&self, cmd: &CmdFields) -> PtLpiOwner {
        PtLpiOwner {
            zone_id: self.zone_id,
            vdev_id: cmd.dev_id,
            event_id: cmd.event as u32,
        }
    }
}

fn intercept_virtual_cmd(cmd: &CmdFields) {
    let intid = match cmd.code {
        ITS_CMD_MAPTI => cmd.intid,
        ITS_CMD_MAPI => cmd.event,
        _ => return,
    };
    match Virt::<LpiId>::try_from(intid as usize) {
        Ok(lpi) => msix_intercept_its(cmd.dev_id as _, cmd.event, lpi),
        Err(raw) => warn!("dropping MSI-X mapping to non-LPI INTID {:#x}", raw),
    }
}

fn vicid_to_icid(vicid: u64, cpu_bitmap: u64) -> Option<u64> {
    let mut count = 0;

    for phys_id in 0..64 {
        if (cpu_bitmap & (1 << phys_id)) != 0 {
            if count == vicid {
                return Some(phys_id);
            }
            count += 1;
        }
    }

    None
}

fn set_cmd2_icid(cmd2: &mut u64, icid: u64) {
    *cmd2 &= !0xffffu64;
    *cmd2 |= icid & 0xffff;
}

static DT_LIST: RwLock<Vec<Arc<RwLock<DeviceTable>>>> = RwLock::new(vec![]);

static CMDQ: Once<Mutex<Cmdq>> = Once::new();

static CT_LIST: RwLock<Vec<Arc<RwLock<CollectionTable>>>> = RwLock::new(vec![]);

pub fn gits_init() {
    CMDQ.call_once(|| Mutex::new(Cmdq::new()));
    dt_list_init();
    ct_list_init();
}

fn dt_list_init() {
    info!("Virtual Device Tables init!");
    let mut list = DT_LIST.write();
    if list.is_empty() {
        for _ in 0..MAX_ZONE_NUM {
            list.push(Arc::new(RwLock::new(DeviceTable::new())));
        }
    }
}

fn ct_list_init() {
    info!("Virtual Collection Tables init!");
    let mut list = CT_LIST.write();
    if list.is_empty() {
        for _ in 0..MAX_ZONE_NUM {
            list.push(Arc::new(RwLock::new(CollectionTable::new())));
        }
    }
}

fn get_dt(zone_id: usize) -> Arc<RwLock<DeviceTable>> {
    assert!(zone_id < MAX_ZONE_NUM, "Invalid zone_id for DeviceTable!");
    let list = DT_LIST.read();
    list[zone_id].clone()
}

fn get_ct(zone_id: usize) -> Arc<RwLock<CollectionTable>> {
    assert!(
        zone_id < MAX_ZONE_NUM,
        "Invalid zone_id for CollectionTable!"
    );
    let list = CT_LIST.read();
    list[zone_id].clone()
}

pub fn set_cbaser(value: usize, zone_id: usize) {
    let mut cmdq = CMDQ.get().unwrap().lock();
    cmdq.set_cbaser(zone_id, value);
}

pub fn read_cbaser(zone_id: usize) -> usize {
    let cmdq = CMDQ.get().unwrap().lock();
    cmdq.read_baser(zone_id)
}

pub fn set_cwriter(value: usize, zone_id: usize) {
    let mut cmdq = CMDQ.get().unwrap().lock();
    cmdq.set_cwriter(zone_id, value);
}

pub fn read_cwriter(zone_id: usize) -> usize {
    let mut cmdq = CMDQ.get().unwrap().lock();
    cmdq.read_cwriter(zone_id)
}

pub fn read_creadr(zone_id: usize) -> usize {
    let mut cmdq = CMDQ.get().unwrap().lock();
    cmdq.read_creadr(zone_id)
}

pub fn read_dt_baser(zone_id: usize) -> usize {
    let binding = get_dt(zone_id);
    let dt = binding.read();
    dt.read_baser()
}

pub fn set_dt_baser(value: usize, zone_id: usize) {
    let binding = get_dt(zone_id);
    let mut dt = binding.write();
    dt.set_baser(value);
}

pub fn read_ct_baser(zone_id: usize) -> usize {
    let binding = get_ct(zone_id);
    let ct = binding.read();
    ct.read_baser()
}

pub fn set_ct_baser(value: usize, zone_id: usize) {
    let binding = get_ct(zone_id);
    let mut ct = binding.write();
    ct.set_baser(value);
}

pub fn gits_reset(zone_id: usize) {
    let mut cmdq = CMDQ.get().unwrap().lock();
    cmdq.reset_vm(zone_id);
    let dt_binding = get_dt(zone_id);
    let mut dt = dt_binding.write();
    dt.set_baser(0);
    let ct_binding = get_ct(zone_id);
    let mut ct = ct_binding.write();
    ct.set_baser(0);
}
