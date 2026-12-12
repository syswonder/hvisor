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

//! Transport-independent VirtIO console device (VirtIO v1.4 Section 5.3).

use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use hvisor_virtio_core::{
    device_id, feature, DmaAccess, FeatureSet, NotifyData, VirtQueue, VirtioDevice, VirtioError,
    VirtioTransportHandle,
};

use crate::sys::linux::{log_info, open_pty, poll, read, write, PollFd, POLLIN};

const QUEUE_RX: u16 = 0;
const QUEUE_TX: u16 = 1;
const QUEUE_MAX_SIZE: u16 = 64;

pub struct VirtioConsole {
    master: Arc<OwnedFd>,
    _slave_keepalive: OwnedFd,
    pty_path: String,
    rx_queue: Arc<Mutex<Option<VirtQueue>>>,
    tx_queue: Option<VirtQueue>,
    handle: Option<Arc<dyn VirtioTransportHandle>>,
    stop: Arc<AtomicBool>,
    rx_thread: Option<JoinHandle<()>>,
}

impl VirtioConsole {
    pub fn new() -> Result<Self, String> {
        let (master, slave, pty_path) = open_pty().map_err(|e| format!("open_pty failed: {e}"))?;
        log_info(&format!("char device redirected to {pty_path}"));
        Ok(Self {
            master: Arc::new(master),
            _slave_keepalive: slave,
            pty_path,
            rx_queue: Arc::new(Mutex::new(None)),
            tx_queue: None,
            handle: None,
            stop: Arc::new(AtomicBool::new(false)),
            rx_thread: None,
        })
    }

    #[allow(dead_code)]
    pub fn pty_path(&self) -> &str {
        &self.pty_path
    }

    fn stop_rx_worker(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.rx_thread.take() {
            let _ = t.join();
        }
        *self.rx_queue.lock().unwrap() = None;
    }
}

impl VirtioDevice for VirtioConsole {
    fn device_id(&self) -> u32 {
        device_id::CONSOLE
    }

    fn num_queues(&self) -> u16 {
        2
    }

    fn queue_max_size(&self, _queue_index: u16) -> u16 {
        QUEUE_MAX_SIZE
    }

    fn device_features(&self) -> FeatureSet {
        FeatureSet::EMPTY
            .with_bit(feature::VERSION_1)
            .with_bit(feature::RING_INDIRECT_DESC)
            .with_bit(feature::RING_EVENT_IDX)
    }

    fn read_config(&self, _offset: u64, data: &mut [u8]) {
        data.fill(0);
    }

    fn activate(
        &mut self,
        handle: Arc<dyn VirtioTransportHandle>,
        mut queues: Vec<VirtQueue>,
    ) -> Result<(), VirtioError> {
        self.stop_rx_worker();
        if queues.len() < 2 {
            return Err(VirtioError::DeviceState("console needs 2 queues"));
        }
        let tx_q = queues.remove(1);
        let rx_q = queues.remove(0);
        *self.rx_queue.lock().unwrap() = Some(rx_q);
        self.tx_queue = Some(tx_q);
        self.handle = Some(Arc::clone(&handle));

        self.stop.store(false, Ordering::Release);
        let stop = Arc::clone(&self.stop);
        let master = Arc::clone(&self.master);
        let rx_queue = Arc::clone(&self.rx_queue);

        self.rx_thread = Some(thread::spawn(move || {
            let mut buf = [0u8; 512];
            while !stop.load(Ordering::Acquire) {
                let mut pfd = PollFd {
                    fd: master.as_raw_fd(),
                    events: POLLIN,
                    revents: 0,
                };
                let ready = unsafe { poll(&mut pfd, 1, 50) };
                if ready <= 0 || (pfd.revents & POLLIN) == 0 {
                    continue;
                }
                let mut guard = rx_queue.lock().unwrap();
                let Some(vq) = guard.as_mut() else {
                    continue;
                };
                let mem = handle.guest_memory();
                let inst = handle.zone_instance();
                let dev_id = handle.device_instance_id();
                let chain = match vq.pop_chain(mem, inst, dev_id) {
                    Ok(Some(c)) => c,
                    _ => continue,
                };
                let n = unsafe { read(master.as_raw_fd(), buf.as_mut_ptr() as *mut _, buf.len()) };
                if n <= 0 {
                    let _ = vq.push_used(mem, inst, dev_id, chain.head_index, 0);
                    continue;
                }
                let mut written = 0usize;
                let total = n as usize;
                for seg in &chain.writable {
                    if written >= total {
                        break;
                    }
                    if let Ok(mut dma) =
                        mem.acquire_dma(inst, dev_id, seg.addr, seg.len as usize, DmaAccess::Write)
                    {
                        let take = (total - written).min(dma.len());
                        dma.as_mut_slice()[..take].copy_from_slice(&buf[written..written + take]);
                        written += take;
                    }
                }
                if let Ok(true) = vq.push_used(mem, inst, dev_id, chain.head_index, written as u32)
                {
                    handle.signal_used(QUEUE_RX);
                }
            }
        }));
        Ok(())
    }

    fn notify_queue(&mut self, queue_index: u16, _data: NotifyData) -> Result<(), VirtioError> {
        if queue_index == QUEUE_RX {
            return Ok(());
        }
        if queue_index != QUEUE_TX {
            return Err(VirtioError::InvalidQueue(queue_index));
        }
        let handle = self
            .handle
            .as_ref()
            .ok_or(VirtioError::DeviceState("console not activated"))?
            .clone();
        let Some(mut tx_q) = self.tx_queue.take() else {
            return Ok(());
        };
        let mem = handle.guest_memory();
        let inst = handle.zone_instance();
        let dev_id = handle.device_instance_id();

        let res = (|| -> Result<(), VirtioError> {
            while let Some(chain) = tx_q.pop_chain(mem, inst, dev_id)? {
                for seg in &chain.readable {
                    let dma =
                        mem.acquire_dma(inst, dev_id, seg.addr, seg.len as usize, DmaAccess::Read)?;
                    let slice = dma.as_slice();
                    let mut off = 0usize;
                    while off < slice.len() {
                        let n = unsafe {
                            write(
                                self.master.as_raw_fd(),
                                slice.as_ptr().add(off) as *const _,
                                slice.len() - off,
                            )
                        };
                        if n <= 0 {
                            break;
                        }
                        off += n as usize;
                    }
                }
                if tx_q.push_used(mem, inst, dev_id, chain.head_index, 0)? {
                    handle.signal_used(QUEUE_TX);
                }
            }
            Ok(())
        })();
        self.tx_queue = Some(tx_q);
        res
    }

    fn reset(&mut self) {
        self.stop_rx_worker();
        self.tx_queue = None;
        self.handle = None;
    }
}
