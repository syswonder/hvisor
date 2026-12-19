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

//! Rust VirtIO MMIO daemon driving `hvisor_virtio_core::MmioTransport` over `HvVirtioBridge`.

#[cfg(target_os = "linux")]
pub use linux_daemon::{control_client, virtio_start};

#[cfg(target_os = "linux")]
mod linux_daemon {
    use core::ptr::{read_volatile, write_volatile};
    use core::sync::atomic::{fence, AtomicU32, Ordering};
    use std::fs;
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use hvisor_abi::{HvVirtioBridge, HvisorDeviceReq, HvisorDeviceRes, MAX_DEVS, MAX_REQ};
    use hvisor_virtio_core::{
        MmioIrqSink, MmioTransport, VirtioDevice, ZoneInstance, ZoneMemRegion, ZoneMemoryTable,
    };

    #[cfg(feature = "gpu")]
    use crate::devices::gpu::VirtioGpu;
    use crate::devices::{
        blk::VirtioBlk, console::VirtioConsole, net::VirtioNet, rng::VirtioRng, scmi::VirtioScmi,
    };
    use crate::json;
    use crate::sys::linux::{
        init_syslog, log_error, log_info, munmap, poll, read, HvisorDev, PollFd, POLLIN,
    };
    use crate::sys::VIRTIO_CTRL_SOCKET_PATH;

    const PATH_MAX_WIRE: usize = 4096;
    const CTRL_MSG_LEN: usize = 256;

    #[repr(C)]
    struct VirtioControlRequest {
        op: [u8; 16],
        json_path: [u8; PATH_MAX_WIRE],
    }

    #[repr(C)]
    struct VirtioControlResponse {
        status: i32,
        message: [u8; CTRL_MSG_LEN],
    }

    struct BridgePtr(*mut HvVirtioBridge);
    unsafe impl Send for BridgePtr {}
    unsafe impl Sync for BridgePtr {}

    struct BridgeIrqSink {
        dev: Arc<HvisorDev>,
        bridge: Arc<BridgePtr>,
        res_lock: Mutex<()>,
    }

    impl MmioIrqSink for BridgeIrqSink {
        fn assert_irq(&self, zone_id: u32, irq_id: u32) {
            let _guard = self.res_lock.lock().unwrap();
            unsafe {
                let b = self.bridge.0;
                let rear = read_volatile(&(*b).res_rear);
                let slot = (rear & (MAX_REQ - 1)) as usize;
                write_volatile(
                    &mut (*b).res_list[slot],
                    HvisorDeviceRes {
                        target_zone: zone_id,
                        irq_id,
                    },
                );
                fence(Ordering::Release);
                write_volatile(&mut (*b).res_rear, (rear + 1) & (MAX_REQ - 1));
                fence(Ordering::SeqCst);
            }
            let _ = self.dev.finish_req();
        }

        fn deassert_irq(&self, zone_id: u32, irq_id: u32) {
            #[cfg(any(target_arch = "x86_64", target_arch = "loongarch64"))]
            {
                let _ = self.dev.deassert_irq(zone_id, irq_id);
            }
            #[cfg(not(any(target_arch = "x86_64", target_arch = "loongarch64")))]
            {
                let _ = (zone_id, irq_id);
            }
        }
    }

    struct RegisteredDev {
        zone_inst: ZoneInstance,
        base_addr: u64,
        len: u64,
        transport: MmioTransport,
    }

    struct DaemonState {
        dev: Arc<HvisorDev>,
        bridge: Arc<BridgePtr>,
        irq_sink: Arc<BridgeIrqSink>,
        mem: Arc<ZoneMemoryTable>,
        next_gen: AtomicU32,
        next_dev_id: AtomicU32,
        devices: Mutex<Vec<RegisteredDev>>,
        zone_gens: Mutex<std::collections::BTreeMap<u32, u32>>,
    }

    impl DaemonState {
        fn publish_mmio_addrs(&self) {
            let devs = self.devices.lock().unwrap();
            unsafe {
                let b = self.bridge.0;
                for i in 0..MAX_DEVS {
                    let addr = devs.get(i).map(|d| d.base_addr).unwrap_or(0);
                    write_volatile(&mut (*b).mmio_addrs[i], addr);
                }
                fence(Ordering::Release);
                write_volatile(&mut (*b).mmio_avail, 1);
                fence(Ordering::SeqCst);
            }
        }

        fn load_json(&self, json_path: &str) -> Result<(), String> {
            let text = fs::read_to_string(json_path)
                .map_err(|e| format!("read virtio config `{json_path}`: {e}"))?;
            let root = json::parse(&text)?;
            let zones = root.req("zones")?.as_array()?;

            for z in zones {
                let zone_id = z.req("id")?.as_u32()?;
                let gen = self.next_gen.fetch_add(1, Ordering::Relaxed);
                let inst = ZoneInstance::new(zone_id, gen);

                let mem_arr = z.req("memory_region")?.as_array()?;
                let mut regions = Vec::with_capacity(mem_arr.len());
                for m in mem_arr {
                    let zone0_ipa = m.req("zone0_ipa")?.as_u64()?;
                    let zonex_ipa = m.req("zonex_ipa")?.as_u64()?;
                    let size = m.req("size")?.as_u64()?;
                    let ptr = self
                        .dev
                        .mmap_guest(zone0_ipa, size as usize)
                        .map_err(|e| format!("mmap zone {zone_id} ipa {zone0_ipa:#x}: {e}"))?;
                    regions.push(ZoneMemRegion {
                        guest_ipa: zonex_ipa,
                        host_addr: ptr as usize,
                        len: size,
                    });
                }
                self.mem
                    .register_zone(inst, regions)
                    .map_err(|e| e.to_string())?;
                self.zone_gens.lock().unwrap().insert(zone_id, gen);

                let dev_arr = z.req("devices")?.as_array()?;
                let mut added = Vec::new();
                for d in dev_arr {
                    let status = d
                        .get("status")
                        .and_then(|v| v.as_str().ok())
                        .unwrap_or("enable");
                    if status != "enable" {
                        continue;
                    }
                    let ty = d.req("type")?.as_str()?;
                    let addr = d.req("addr")?.as_u64()?;
                    let len = d.req("len")?.as_u64()?;
                    let irq = d.req("irq")?.as_u32()?;
                    let dev_box: Box<dyn VirtioDevice> = match ty {
                        "blk" => {
                            let img = d.req("img")?.as_str()?;
                            Box::new(VirtioBlk::open(img)?)
                        }
                        "console" => Box::new(VirtioConsole::new()?),
                        "rng" => Box::new(VirtioRng::open()?),
                        "net" => {
                            let tap = d.req("tap")?.as_str()?;
                            let mut mac = [0x02, 0x00, 0x00, 0x00, 0x01, 0x01];
                            if let Some(m) = d.get("mac") {
                                let arr = m.as_array()?;
                                for (i, b) in arr.iter().take(6).enumerate() {
                                    mac[i] = b.as_u8()?;
                                }
                            }
                            Box::new(VirtioNet::open(tap, mac)?)
                        }
                        "gpu" => {
                            #[cfg(feature = "gpu")]
                            {
                                let width = d.req("width")?.as_u32()?;
                                let height = d.req("height")?.as_u32()?;
                                Box::new(VirtioGpu::new(width, height)?)
                            }
                            #[cfg(not(feature = "gpu"))]
                            {
                                return Err("GPU support was not built into hvisor-rs".into());
                            }
                        }
                        "scmi" => {
                            let parse_ids = |key: &str| -> Result<Vec<u32>, String> {
                                match d.get(key) {
                                    None => Ok(Vec::new()),
                                    Some(value) => {
                                        value.as_array()?.iter().map(|item| item.as_u32()).collect()
                                    }
                                }
                            };
                            let clock_ids = parse_ids("clock_ids")?;
                            let reset_ids = parse_ids("reset_ids")?;
                            let power_ids = parse_ids("power_ids")?;
                            Box::new(VirtioScmi::new(
                                Arc::clone(&self.dev),
                                zone_id,
                                clock_ids,
                                reset_ids,
                                power_ids,
                            ))
                        }
                        other => {
                            log_info(&format!("skipping unsupported device type `{other}`"));
                            continue;
                        }
                    };
                    let dev_id = self.next_dev_id.fetch_add(1, Ordering::Relaxed);
                    let transport = MmioTransport::new(
                        dev_box,
                        inst,
                        dev_id,
                        irq,
                        Arc::clone(&self.irq_sink) as _,
                        Arc::clone(&self.mem) as _,
                    );
                    added.push(RegisteredDev {
                        zone_inst: inst,
                        base_addr: addr,
                        len,
                        transport,
                    });
                }
                let mut list = self.devices.lock().unwrap();
                for item in added {
                    if list.iter().any(|e| e.base_addr == item.base_addr) {
                        return Err(format!("MMIO address conflict at {:#x}", item.base_addr));
                    }
                    list.push(item);
                }
            }
            self.publish_mmio_addrs();
            Ok(())
        }

        fn cleanup_zone(&self, zone_id: u32) -> Result<(), String> {
            let removed: Vec<RegisteredDev> = {
                let mut devs = self.devices.lock().unwrap();
                let mut keep = Vec::with_capacity(devs.len());
                let mut drop_list = Vec::new();
                for d in devs.drain(..) {
                    if d.zone_inst.zone_id == zone_id {
                        drop_list.push(d);
                    } else {
                        keep.push(d);
                    }
                }
                *devs = keep;
                drop_list
            };
            self.publish_mmio_addrs();
            for mut d in removed {
                d.transport.close();
            }
            let gen = self.zone_gens.lock().unwrap().remove(&zone_id);
            if let Some(gen) = gen {
                let regions = self
                    .mem
                    .drain_and_remove(ZoneInstance::new(zone_id, gen), Duration::from_secs(5))
                    .map_err(|e| e.to_string())?;
                for r in regions {
                    unsafe { munmap(r.host_addr as *mut _, r.len as usize) };
                }
            }
            Ok(())
        }

        fn handle_mmio_req(&self, req: &HvisorDeviceReq) {
            let mut out_val: u64 = 0;
            {
                let mut devs = self.devices.lock().unwrap();
                if let Some(d) = devs.iter_mut().find(|d| {
                    d.zone_inst.zone_id == req.src_zone
                        && req.address >= d.base_addr
                        && req.address < d.base_addr + d.len
                }) {
                    let off = req.address - d.base_addr;
                    if req.is_write != 0 {
                        if let Err(err) = d.transport.write(off, req.value, req.size as usize) {
                            log_error(&format!("MMIO write err at {:#x}: {err}", req.address));
                        }
                    } else {
                        out_val = d.transport.read(off, req.size as usize);
                    }
                }
            }
            if req.need_interrupt == 0 {
                let cpu = req.src_cpu as usize;
                unsafe {
                    let b = self.bridge.0;
                    if req.is_write == 0 {
                        write_volatile(&mut (*b).cfg_values[cpu], out_val);
                    }
                    fence(Ordering::Release);
                    let old_flag = read_volatile(&(*b).cfg_flags[cpu]);
                    write_volatile(&mut (*b).cfg_flags[cpu], old_flag.wrapping_add(1));
                    fence(Ordering::SeqCst);
                }
            }
        }
    }

    fn spawn_control_server(state: Arc<DaemonState>) -> Result<(), String> {
        let sock = Path::new(VIRTIO_CTRL_SOCKET_PATH);
        let _ = fs::remove_file(sock);
        let listener =
            UnixListener::bind(sock).map_err(|e| format!("bind {VIRTIO_CTRL_SOCKET_PATH}: {e}"))?;
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                handle_control_client(stream, &state);
            }
        });
        Ok(())
    }

    fn handle_control_client(mut stream: UnixStream, state: &DaemonState) {
        let mut raw_req = [0u8; core::mem::size_of::<VirtioControlRequest>()];
        if stream.read_exact(&mut raw_req).is_err() {
            return;
        }
        let req: VirtioControlRequest =
            unsafe { core::ptr::read_unaligned(raw_req.as_ptr() as *const _) };
        let op_end = req.op.iter().position(|&b| b == 0).unwrap_or(req.op.len());
        let op = String::from_utf8_lossy(&req.op[..op_end]);
        let arg_end = req
            .json_path
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(req.json_path.len());
        let arg = String::from_utf8_lossy(&req.json_path[..arg_end]);

        let (status, msg) = match op.as_ref() {
            "add" => match state.load_json(&arg) {
                Ok(()) => (0, "virtio add succeeded".to_string()),
                Err(e) => (-1, format!("virtio add failed: {e}")),
            },
            "cleanup-zone" => match arg.parse::<u32>() {
                Ok(zid) => match state.cleanup_zone(zid) {
                    Ok(()) => (0, "virtio cleanup zone succeeded".to_string()),
                    Err(e) => (-1, format!("virtio cleanup failed: {e}")),
                },
                Err(_) => (-22, "invalid zone id".to_string()),
            },
            _ => (-22, "unknown control op".to_string()),
        };
        let mut resp = VirtioControlResponse {
            status,
            message: [0; CTRL_MSG_LEN],
        };
        let bytes = msg.as_bytes();
        let n = bytes.len().min(CTRL_MSG_LEN - 1);
        resp.message[..n].copy_from_slice(&bytes[..n]);
        let raw_resp = unsafe {
            core::slice::from_raw_parts(
                &resp as *const VirtioControlResponse as *const u8,
                core::mem::size_of::<VirtioControlResponse>(),
            )
        };
        let _ = stream.write_all(raw_resp);
    }

    pub fn control_client(op: &str, arg: &str, ignore_missing: bool) -> Result<(), String> {
        let mut stream = match UnixStream::connect(VIRTIO_CTRL_SOCKET_PATH) {
            Ok(s) => s,
            Err(_) if ignore_missing => return Ok(()),
            Err(e) => return Err(format!("connect {VIRTIO_CTRL_SOCKET_PATH}: {e}")),
        };
        let mut req = VirtioControlRequest {
            op: [0; 16],
            json_path: [0; PATH_MAX_WIRE],
        };
        let op_b = op.as_bytes();
        req.op[..op_b.len().min(15)].copy_from_slice(&op_b[..op_b.len().min(15)]);
        let arg_b = arg.as_bytes();
        req.json_path[..arg_b.len().min(PATH_MAX_WIRE - 1)]
            .copy_from_slice(&arg_b[..arg_b.len().min(PATH_MAX_WIRE - 1)]);
        let raw_req = unsafe {
            core::slice::from_raw_parts(
                &req as *const VirtioControlRequest as *const u8,
                core::mem::size_of::<VirtioControlRequest>(),
            )
        };
        stream
            .write_all(raw_req)
            .map_err(|e| format!("write ctrl req: {e}"))?;
        let mut raw_resp = [0u8; core::mem::size_of::<VirtioControlResponse>()];
        stream
            .read_exact(&mut raw_resp)
            .map_err(|e| format!("read ctrl resp: {e}"))?;
        let resp: VirtioControlResponse =
            unsafe { core::ptr::read_unaligned(raw_resp.as_ptr() as *const _) };
        let end = resp
            .message
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(resp.message.len());
        let msg = String::from_utf8_lossy(&resp.message[..end]);
        if resp.status != 0 {
            return Err(msg.into_owned());
        }
        if !msg.is_empty() {
            println!("{msg}");
        }
        Ok(())
    }

    pub fn virtio_start(json_path: &str) -> Result<(), String> {
        init_syslog();
        let dev = Arc::new(HvisorDev::open().map_err(|e| format!("open /dev/hvisor: {e}"))?);
        let (efd, bridge_ptr) = dev
            .init_virtio()
            .map_err(|e| format!("init_virtio failed: {e}"))?;
        let bridge = Arc::new(BridgePtr(bridge_ptr));
        let irq_sink = Arc::new(BridgeIrqSink {
            dev: Arc::clone(&dev),
            bridge: Arc::clone(&bridge),
            res_lock: Mutex::new(()),
        });
        let state = Arc::new(DaemonState {
            dev,
            bridge: Arc::clone(&bridge),
            irq_sink,
            mem: Arc::new(ZoneMemoryTable::new()),
            next_gen: AtomicU32::new(1),
            next_dev_id: AtomicU32::new(1),
            devices: Mutex::new(Vec::new()),
            zone_gens: Mutex::new(std::collections::BTreeMap::new()),
        });
        state.load_json(json_path)?;
        spawn_control_server(Arc::clone(&state))?;
        log_info("virtio request handler loop started (Rust hvisor-rs).");

        loop {
            let mut handled = false;
            loop {
                let req_opt = unsafe {
                    let b = bridge.0;
                    let front = read_volatile(&(*b).req_front);
                    let rear = read_volatile(&(*b).req_rear);
                    fence(Ordering::Acquire);
                    if front == rear {
                        None
                    } else {
                        let slot = (front & (MAX_REQ - 1)) as usize;
                        let req = read_volatile(&(*b).req_list[slot]);
                        fence(Ordering::Release);
                        write_volatile(&mut (*b).req_front, (front + 1) & (MAX_REQ - 1));
                        fence(Ordering::SeqCst);
                        Some(req)
                    }
                };
                match req_opt {
                    Some(req) => {
                        handled = true;
                        state.handle_mmio_req(&req);
                    }
                    None => break,
                }
            }
            if !handled {
                unsafe {
                    let b = bridge.0;
                    write_volatile(&mut (*b).need_wakeup, 1);
                    fence(Ordering::SeqCst);
                    let front = read_volatile(&(*b).req_front);
                    let rear = read_volatile(&(*b).req_rear);
                    if front != rear {
                        write_volatile(&mut (*b).need_wakeup, 0);
                        continue;
                    }
                }
                let mut pfd = PollFd {
                    fd: efd.as_raw_fd(),
                    events: POLLIN,
                    revents: 0,
                };
                let _ = unsafe { poll(&mut pfd, 1, 50) };
                let mut val: u64 = 0;
                let _ = unsafe { read(efd.as_raw_fd(), &mut val as *mut u64 as *mut _, 8) };
                unsafe {
                    write_volatile(&mut (*bridge.0).need_wakeup, 0);
                    fence(Ordering::SeqCst);
                }
            }
        }
    }
}
