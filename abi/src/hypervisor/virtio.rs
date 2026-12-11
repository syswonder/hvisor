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

pub const MAX_REQ: u32 = 32;
pub const MAX_DEVS: usize = 128;
pub const MAX_CPUS: usize = 32;

/// Request queued from hvisor to the root-zone virtio-mmio daemon.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvisorDeviceReq {
    pub src_cpu: u64,
    pub address: u64,
    pub size: u64,
    pub value: u64,
    pub src_zone: u32,
    pub is_write: u8,
    pub need_interrupt: u8,
    pub padding: u16,
}

impl HvisorDeviceReq {
    pub const fn new(
        src_cpu: u64,
        address: u64,
        size: u64,
        value: u64,
        src_zone: u32,
        is_write: bool,
        need_interrupt: u8,
    ) -> Self {
        Self {
            src_cpu,
            address,
            size,
            value,
            src_zone,
            is_write: is_write as u8,
            need_interrupt,
            padding: 0,
        }
    }
}

/// Completion entry queued from the root-zone virtio-mmio daemon back to hvisor.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvisorDeviceRes {
    pub target_zone: u32,
    pub irq_id: u32,
}

/// Single-page shared memory bridge between hvisor and root Linux virtio-mmio backend.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HvVirtioBridge {
    pub req_front: u32,
    pub req_rear: u32,
    pub res_front: u32,
    pub res_rear: u32,
    pub req_list: [HvisorDeviceReq; MAX_REQ as usize],
    pub res_list: [HvisorDeviceRes; MAX_REQ as usize],
    pub cfg_flags: [u64; MAX_CPUS],
    pub cfg_values: [u64; MAX_CPUS],
    pub mmio_addrs: [u64; MAX_DEVS],
    pub mmio_avail: u8,
    pub need_wakeup: u8,
}

#[cfg(test)]
const _: () = assert!(core::mem::size_of::<HvVirtioBridge>() <= 4096);
