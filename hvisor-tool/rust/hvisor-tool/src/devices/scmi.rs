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

//! Transport-independent VirtIO SCMI device.
//!
//! The SCMI protocol server lives in the Rust backend; the actual clock, power,
//! and reset operations are forwarded to the hvisor SCMI ioctls.

use std::sync::Arc;

use hvisor_abi::{
    HvScmiClockArgs, HvScmiPowerArgs, HvScmiPowerAttr, HvScmiPowerStateInfo, HvScmiResetArgs,
    HvScmiResetInfo, HVISOR_SCMI_CLOCK_CONFIG_GET, HVISOR_SCMI_CLOCK_CONFIG_SET,
    HVISOR_SCMI_CLOCK_GET_ATTRIBUTES, HVISOR_SCMI_CLOCK_NAME_GET, HVISOR_SCMI_CLOCK_RATE_GET,
    HVISOR_SCMI_CLOCK_RATE_SET, HVISOR_SCMI_POWER_GET_ATTRIBUTES, HVISOR_SCMI_POWER_STATE_GET,
    HVISOR_SCMI_POWER_STATE_SET, HVISOR_SCMI_RESET_RESET,
};
use hvisor_virtio_core::{
    device_id, feature, DmaAccess, FeatureSet, NotifyData, VirtQueue, VirtioDevice, VirtioError,
    VirtioTransportHandle,
};

use crate::sys::linux::{log_error, log_info, HvisorDev};

const SCMI_MAX_QUEUES: u16 = 2;
const SCMI_QUEUE_TX: u16 = 0;
const SCMI_QUEUE_MAX_SIZE: u16 = 64;
const SCMI_MAX_BUFFER_SIZE: usize = 1024 * 1024;

const SCMI_PROTO_ID_BASE: u8 = 0x10;
const SCMI_PROTO_ID_POWER: u8 = 0x11;
const SCMI_PROTO_ID_CLOCK: u8 = 0x14;
const SCMI_PROTO_ID_RESET: u8 = 0x16;

const SCMI_MSG_TYPE_COMMAND: u8 = 0;

const SCMI_COMMON_MSG_VERSION: u8 = 0x0;
const SCMI_COMMON_MSG_PROTOCOL_ATTRIBUTES: u8 = 0x1;
const SCMI_COMMON_MSG_MESSAGE_ATTRIBUTES: u8 = 0x2;

const SCMI_BASE_MSG_DISCOVER_VENDOR: u8 = 0x3;
const SCMI_BASE_MSG_DISCOVER_SUB_VENDOR: u8 = 0x4;
const SCMI_BASE_MSG_DISCOVER_IMPL_VERSION: u8 = 0x5;
const SCMI_BASE_MSG_DISCOVER_LIST_PROTOCOLS: u8 = 0x6;
const SCMI_BASE_MSG_DISCOVER_AGENT: u8 = 0x7;
const SCMI_BASE_MSG_NOTIFY_ERRORS: u8 = 0x8;

const SCMI_CLOCK_MSG_CLK_ATTRIBUTES: u8 = 0x3;
const SCMI_CLOCK_MSG_DESCRIBE_RATES: u8 = 0x4;
const SCMI_CLOCK_MSG_RATE_SET: u8 = 0x5;
const SCMI_CLOCK_MSG_RATE_GET: u8 = 0x6;
const SCMI_CLOCK_MSG_CONFIG_SET: u8 = 0x7;
const SCMI_CLOCK_MSG_NAME_GET: u8 = 0x8;
const SCMI_CLOCK_MSG_CONFIG_GET: u8 = 0xB;

const SCMI_RESET_MSG_RESET_ATTRIBUTES: u8 = 0x3;
const SCMI_RESET_MSG_RESET: u8 = 0x4;
const SCMI_RESET_MSG_RESET_NOTIFY: u8 = 0x5;

const SCMI_POWER_MSG_POWER_DOMAIN_ATTRIBUTES: u8 = 0x3;
const SCMI_POWER_MSG_POWER_STATE_SET: u8 = 0x4;
const SCMI_POWER_MSG_POWER_STATE_GET: u8 = 0x5;
const SCMI_POWER_MSG_POWER_STATE_NOTIFY: u8 = 0x6;

const SCMI_BASE_VERSION: u32 = 0x20001;
const SCMI_CLOCK_VERSION: u32 = 0x30000;
const SCMI_RESET_VERSION: u32 = 0x20000;
const SCMI_POWER_VERSION: u32 = 0x20000;

const SCMI_SUCCESS: i32 = 0;
const SCMI_ERR_SUPPORT: i32 = -1;
const SCMI_ERR_PARAMS: i32 = -2;
const SCMI_ERR_ENTRY: i32 = -4;
const SCMI_ERR_RANGE: i32 = -5;
const SCMI_ERR_GENERIC: i32 = -8;

#[derive(Clone, Copy)]
struct ScmiHeader {
    msg_id: u8,
    msg_type: u8,
    protocol_id: u8,
    token: u16,
}

impl ScmiHeader {
    fn parse(request: &[u8]) -> Option<Self> {
        if request.len() < 4 {
            return None;
        }
        let raw = u32::from_le_bytes([request[0], request[1], request[2], request[3]]);
        Some(Self {
            msg_id: (raw & 0xff) as u8,
            msg_type: ((raw >> 8) & 0x3) as u8,
            protocol_id: ((raw >> 10) & 0xff) as u8,
            token: ((raw >> 18) & 0x3ff) as u16,
        })
    }

    fn response_prefix(self) -> Vec<u8> {
        let raw = (self.msg_id as u32 & 0xff)
            | ((self.msg_type as u32 & 0x3) << 8)
            | ((self.protocol_id as u32 & 0xff) << 10)
            | ((self.token as u32 & 0x3ff) << 18);
        raw.to_le_bytes().to_vec()
    }
}

fn response_for(header: ScmiHeader, status: i32) -> Vec<u8> {
    let mut response = header.response_prefix();
    response.extend_from_slice(&status.to_le_bytes());
    response
}

fn read_u32(request: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    if end > request.len() {
        return None;
    }
    Some(u32::from_le_bytes([
        request[offset],
        request[offset + 1],
        request[offset + 2],
        request[offset + 3],
    ]))
}

fn push_u32(buf: &mut Vec<u8>, value: u32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(buf: &mut Vec<u8>, value: u64) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn source_name(bytes: &[core::ffi::c_char]) -> Vec<u8> {
    bytes.iter().map(|c| *c as u8).collect()
}

fn name_len(bytes: &[u8]) -> usize {
    bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len())
}

fn response_name(src: &[u8], width: usize) -> Vec<u8> {
    let mut out = vec![0u8; width];
    let copy = name_len(src).min(width.saturating_sub(1));
    out[..copy].copy_from_slice(&src[..copy]);
    out
}

pub struct VirtioScmi {
    dev: Arc<HvisorDev>,
    zone_id: u32,
    clock_ids: Vec<u32>,
    reset_ids: Vec<u32>,
    power_ids: Vec<u32>,
    protocols: Vec<u8>,
    queue: Option<VirtQueue>,
    handle: Option<Arc<dyn VirtioTransportHandle>>,
}

impl VirtioScmi {
    pub fn new(
        dev: Arc<HvisorDev>,
        zone_id: u32,
        clock_ids: Vec<u32>,
        reset_ids: Vec<u32>,
        power_ids: Vec<u32>,
    ) -> Self {
        let mut protocols = vec![SCMI_PROTO_ID_BASE];
        if !clock_ids.is_empty() {
            protocols.push(SCMI_PROTO_ID_CLOCK);
        }
        if !power_ids.is_empty() {
            protocols.push(SCMI_PROTO_ID_POWER);
        }
        if !reset_ids.is_empty() {
            protocols.push(SCMI_PROTO_ID_RESET);
        }
        Self {
            dev,
            zone_id,
            clock_ids,
            reset_ids,
            power_ids,
            protocols,
            queue: None,
            handle: None,
        }
    }

    fn clock_phys_id(&self, index: u32) -> Option<u32> {
        self.clock_ids.get(index as usize).copied()
    }

    fn reset_phys_id(&self, index: u32) -> Option<u32> {
        self.reset_ids.get(index as usize).copied()
    }

    fn power_phys_id(&self, index: u32) -> Option<u32> {
        self.power_ids.get(index as usize).copied()
    }

    fn zeroed_clock_args(&self) -> HvScmiClockArgs {
        let mut args: HvScmiClockArgs = unsafe { core::mem::zeroed() };
        args.zone_id = self.zone_id;
        args
    }

    fn zeroed_power_args(&self) -> HvScmiPowerArgs {
        let mut args: HvScmiPowerArgs = unsafe { core::mem::zeroed() };
        args.zone_id = self.zone_id;
        args
    }

    fn zeroed_reset_args(&self) -> HvScmiResetArgs {
        unsafe { core::mem::zeroed() }
    }

    fn clock_ioctl(&self, subcmd: u32, args: &mut HvScmiClockArgs) -> Result<(), i32> {
        self.dev.scmi_clock(subcmd, args).map_err(|e| {
            log_error(&format!("SCMI clock ioctl {subcmd:#x} failed: {e}"));
            SCMI_ERR_GENERIC
        })
    }

    fn reset_ioctl(&self, subcmd: u32, args: &mut HvScmiResetArgs) -> Result<(), i32> {
        self.dev.scmi_reset(subcmd, args).map_err(|e| {
            log_error(&format!("SCMI reset ioctl {subcmd:#x} failed: {e}"));
            SCMI_ERR_GENERIC
        })
    }

    fn power_ioctl(&self, subcmd: u32, args: &mut HvScmiPowerArgs) -> Result<(), i32> {
        self.dev.scmi_power(subcmd, args).map_err(|e| {
            log_error(&format!("SCMI power ioctl {subcmd:#x} failed: {e}"));
            SCMI_ERR_GENERIC
        })
    }

    fn base_request(&self, msg_id: u8, request: &[u8], header: ScmiHeader) -> Result<Vec<u8>, i32> {
        match msg_id {
            SCMI_COMMON_MSG_VERSION => {
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, SCMI_BASE_VERSION);
                Ok(response)
            }
            SCMI_COMMON_MSG_PROTOCOL_ATTRIBUTES => {
                let mut response = response_for(header, SCMI_SUCCESS);
                response.push(self.protocols.len() as u8);
                response.push(1);
                response.extend_from_slice(&[0, 0]);
                Ok(response)
            }
            SCMI_BASE_MSG_DISCOVER_VENDOR => {
                let mut response = response_for(header, SCMI_SUCCESS);
                response.extend_from_slice(&response_name(b"HVIS", 16));
                Ok(response)
            }
            SCMI_BASE_MSG_DISCOVER_SUB_VENDOR => {
                let mut response = response_for(header, SCMI_SUCCESS);
                response.extend_from_slice(&response_name(b"SUB_HVIS", 16));
                Ok(response)
            }
            SCMI_BASE_MSG_DISCOVER_IMPL_VERSION => {
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, 1);
                Ok(response)
            }
            SCMI_BASE_MSG_DISCOVER_LIST_PROTOCOLS => {
                let skip = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let total = self.protocols.len();
                let start = (skip as usize).min(total);
                let remaining = total - start;
                let count = remaining;
                let slots = (count + 3) / 4;
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, count as u32);
                let mut slot_bytes = vec![0u8; slots * 4];
                for (i, protocol) in self.protocols[start..].iter().enumerate() {
                    slot_bytes[i] = *protocol;
                }
                response.extend_from_slice(&slot_bytes);
                Ok(response)
            }
            SCMI_BASE_MSG_DISCOVER_AGENT => {
                let agent_id = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                if agent_id != 0xffff_ffff && agent_id != 0 {
                    return Err(SCMI_ERR_ENTRY);
                }
                let mut response = response_for(header, SCMI_SUCCESS);
                response.extend_from_slice(&response_name(
                    if agent_id == 0xffff_ffff {
                        b"OSPM"
                    } else {
                        b"platform"
                    },
                    16,
                ));
                Ok(response)
            }
            SCMI_BASE_MSG_NOTIFY_ERRORS => {
                let _ = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                Ok(response_for(header, SCMI_SUCCESS))
            }
            _ => Err(SCMI_ERR_SUPPORT),
        }
    }

    fn clock_request(
        &self,
        msg_id: u8,
        request: &[u8],
        header: ScmiHeader,
    ) -> Result<Vec<u8>, i32> {
        match msg_id {
            SCMI_COMMON_MSG_VERSION => {
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, SCMI_CLOCK_VERSION);
                Ok(response)
            }
            SCMI_COMMON_MSG_PROTOCOL_ATTRIBUTES => {
                let mut response = response_for(header, SCMI_SUCCESS);
                response.extend_from_slice(&(self.clock_ids.len() as u16).to_le_bytes());
                response.push(1);
                response.push(0);
                Ok(response)
            }
            SCMI_CLOCK_MSG_CLK_ATTRIBUTES => {
                let clock_id = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let Some(phys_id) = self.clock_phys_id(clock_id) else {
                    return Err(SCMI_ERR_ENTRY);
                };
                let mut args = self.zeroed_clock_args();
                args.u.clock_attr.clock_id = phys_id;
                self.clock_ioctl(HVISOR_SCMI_CLOCK_GET_ATTRIBUTES, &mut args)?;
                let attr = unsafe { args.u.clock_attr };
                let name = source_name(&attr.clock_name);
                let name_length = name_len(&name);
                let mut attributes = 0u32;
                if attr.enabled != 0 {
                    attributes |= 1 << 0;
                }
                if attr.parent_id != u32::MAX {
                    attributes |= 1 << 28;
                }
                if name_length >= 16 {
                    attributes |= 1 << 29;
                }
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, attributes);
                response.extend_from_slice(&response_name(&name, 16));
                push_u32(&mut response, 0);
                Ok(response)
            }
            SCMI_CLOCK_MSG_DESCRIBE_RATES => {
                let clock_id = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let rate_index = read_u32(request, 8).ok_or(SCMI_ERR_PARAMS)?;
                let _ = self.clock_phys_id(clock_id).ok_or(SCMI_ERR_ENTRY)?;
                if rate_index > 0 {
                    return Err(SCMI_ERR_RANGE);
                }
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, (1 << 12) | 3);
                push_u64(&mut response, 0);
                push_u64(&mut response, 10_000_000_000);
                push_u64(&mut response, 1);
                Ok(response)
            }
            SCMI_CLOCK_MSG_RATE_GET => {
                let clock_id = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let phys_id = self.clock_phys_id(clock_id).ok_or(SCMI_ERR_ENTRY)?;
                let mut args = self.zeroed_clock_args();
                args.u.clock_rate_info.clock_id = phys_id;
                self.clock_ioctl(HVISOR_SCMI_CLOCK_RATE_GET, &mut args)?;
                let rate = unsafe { args.u.clock_rate_info.rate };
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u64(&mut response, rate);
                Ok(response)
            }
            SCMI_CLOCK_MSG_RATE_SET => {
                let flags = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let clock_id = read_u32(request, 8).ok_or(SCMI_ERR_PARAMS)?;
                let low = read_u32(request, 12).ok_or(SCMI_ERR_PARAMS)?;
                let high = read_u32(request, 16).ok_or(SCMI_ERR_PARAMS)?;
                let phys_id = self.clock_phys_id(clock_id).ok_or(SCMI_ERR_ENTRY)?;
                if flags & 1 != 0 {
                    return Err(SCMI_ERR_SUPPORT);
                }
                let mut args = self.zeroed_clock_args();
                args.u.clock_rate_set_info.clock_id = phys_id;
                args.u.clock_rate_set_info.flags = flags;
                args.u.clock_rate_set_info.rate = ((high as u64) << 32) | low as u64;
                self.clock_ioctl(HVISOR_SCMI_CLOCK_RATE_SET, &mut args)?;
                Ok(response_for(header, SCMI_SUCCESS))
            }
            SCMI_CLOCK_MSG_CONFIG_GET => {
                let clock_id = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let flags = read_u32(request, 8).ok_or(SCMI_ERR_PARAMS)?;
                let phys_id = self.clock_phys_id(clock_id).ok_or(SCMI_ERR_ENTRY)?;
                if flags & 0xff != 0 {
                    return Err(SCMI_ERR_PARAMS);
                }
                let mut args = self.zeroed_clock_args();
                args.u.clock_config_info.clock_id = phys_id;
                args.u.clock_config_info.flags = flags;
                self.clock_ioctl(HVISOR_SCMI_CLOCK_CONFIG_GET, &mut args)?;
                let config = unsafe { args.u.clock_config_info };
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, 0);
                push_u32(&mut response, config.config);
                push_u32(&mut response, config.extended_config_val);
                Ok(response)
            }
            SCMI_CLOCK_MSG_CONFIG_SET => {
                let clock_id = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let attributes = read_u32(request, 8).ok_or(SCMI_ERR_PARAMS)?;
                let phys_id = self.clock_phys_id(clock_id).ok_or(SCMI_ERR_ENTRY)?;
                let mut args = self.zeroed_clock_args();
                args.u.clock_config_info.clock_id = phys_id;
                args.u.clock_config_info.config = attributes;
                self.clock_ioctl(HVISOR_SCMI_CLOCK_CONFIG_SET, &mut args)?;
                Ok(response_for(header, SCMI_SUCCESS))
            }
            SCMI_CLOCK_MSG_NAME_GET => {
                let clock_id = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let phys_id = self.clock_phys_id(clock_id).ok_or(SCMI_ERR_ENTRY)?;
                let mut args = self.zeroed_clock_args();
                args.u.clock_name_info.clock_id = phys_id;
                self.clock_ioctl(HVISOR_SCMI_CLOCK_NAME_GET, &mut args)?;
                let info = unsafe { args.u.clock_name_info };
                let name = source_name(&info.name);
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, 0);
                response.extend_from_slice(&response_name(&name, 64));
                Ok(response)
            }
            _ => Err(SCMI_ERR_SUPPORT),
        }
    }

    fn reset_request(
        &self,
        msg_id: u8,
        request: &[u8],
        header: ScmiHeader,
    ) -> Result<Vec<u8>, i32> {
        match msg_id {
            SCMI_COMMON_MSG_VERSION => {
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, SCMI_RESET_VERSION);
                Ok(response)
            }
            SCMI_COMMON_MSG_PROTOCOL_ATTRIBUTES => {
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, self.reset_ids.len() as u32);
                Ok(response)
            }
            SCMI_RESET_MSG_RESET_ATTRIBUTES => {
                let domain_id = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let phys_id = self.reset_phys_id(domain_id).ok_or(SCMI_ERR_ENTRY)?;
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, 0);
                push_u32(&mut response, 100);
                let name = format!("rst_{phys_id}");
                response.extend_from_slice(&response_name(name.as_bytes(), 16));
                Ok(response)
            }
            SCMI_RESET_MSG_RESET => {
                let domain_id = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let flags = read_u32(request, 8).ok_or(SCMI_ERR_PARAMS)?;
                let reset_state = read_u32(request, 12).ok_or(SCMI_ERR_PARAMS)?;
                let phys_id = self.reset_phys_id(domain_id).ok_or(SCMI_ERR_ENTRY)?;
                if flags & (1 << 2) != 0 {
                    return Err(SCMI_ERR_SUPPORT);
                }
                let mut args = self.zeroed_reset_args();
                args.u.reset_info = HvScmiResetInfo {
                    domain_id: phys_id,
                    flags,
                    reset_state,
                };
                self.reset_ioctl(HVISOR_SCMI_RESET_RESET, &mut args)?;
                log_info(&format!(
                    "SCMI reset domain {domain_id} phys {phys_id} flags={flags:#x} state={reset_state}"
                ));
                Ok(response_for(header, SCMI_SUCCESS))
            }
            SCMI_RESET_MSG_RESET_NOTIFY => Err(SCMI_ERR_SUPPORT),
            _ => Err(SCMI_ERR_SUPPORT),
        }
    }

    fn power_request(
        &self,
        msg_id: u8,
        request: &[u8],
        header: ScmiHeader,
    ) -> Result<Vec<u8>, i32> {
        match msg_id {
            SCMI_COMMON_MSG_VERSION => {
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, SCMI_POWER_VERSION);
                Ok(response)
            }
            SCMI_COMMON_MSG_PROTOCOL_ATTRIBUTES => {
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, self.power_ids.len() as u32);
                Ok(response)
            }
            SCMI_COMMON_MSG_MESSAGE_ATTRIBUTES => Err(SCMI_ERR_SUPPORT),
            SCMI_POWER_MSG_POWER_DOMAIN_ATTRIBUTES => {
                let domain_id = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let phys_id = self.power_phys_id(domain_id).ok_or(SCMI_ERR_ENTRY)?;
                let mut args = self.zeroed_power_args();
                args.u.power_attr = HvScmiPowerAttr {
                    domain_id: phys_id,
                    flags: 0,
                    name: [0; 64],
                };
                self.power_ioctl(HVISOR_SCMI_POWER_GET_ATTRIBUTES, &mut args)?;
                let attr = unsafe { args.u.power_attr };
                let name = source_name(&attr.name);
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, 1 << 29);
                response.extend_from_slice(&response_name(&name, 16));
                Ok(response)
            }
            SCMI_POWER_MSG_POWER_STATE_SET => {
                let flags = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let domain_id = read_u32(request, 8).ok_or(SCMI_ERR_PARAMS)?;
                let power_state = read_u32(request, 12).ok_or(SCMI_ERR_PARAMS)?;
                let phys_id = self.power_phys_id(domain_id).ok_or(SCMI_ERR_ENTRY)?;
                if flags & 1 != 0 {
                    return Err(SCMI_ERR_SUPPORT);
                }
                let mut args = self.zeroed_power_args();
                args.u.power_state_info = HvScmiPowerStateInfo {
                    domain_id: phys_id,
                    power_state,
                };
                self.power_ioctl(HVISOR_SCMI_POWER_STATE_SET, &mut args)?;
                Ok(response_for(header, SCMI_SUCCESS))
            }
            SCMI_POWER_MSG_POWER_STATE_GET => {
                let domain_id = read_u32(request, 4).ok_or(SCMI_ERR_PARAMS)?;
                let phys_id = self.power_phys_id(domain_id).ok_or(SCMI_ERR_ENTRY)?;
                let mut args = self.zeroed_power_args();
                args.u.power_state_info = HvScmiPowerStateInfo {
                    domain_id: phys_id,
                    power_state: 0,
                };
                self.power_ioctl(HVISOR_SCMI_POWER_STATE_GET, &mut args)?;
                let state = unsafe { args.u.power_state_info.power_state };
                let mut response = response_for(header, SCMI_SUCCESS);
                push_u32(&mut response, state);
                Ok(response)
            }
            SCMI_POWER_MSG_POWER_STATE_NOTIFY => Err(SCMI_ERR_SUPPORT),
            _ => Err(SCMI_ERR_SUPPORT),
        }
    }

    fn handle_request(&self, request: &[u8], capacity: usize) -> Vec<u8> {
        let Some(header) = ScmiHeader::parse(request) else {
            return Vec::new();
        };
        if header.msg_type != SCMI_MSG_TYPE_COMMAND {
            let response = response_for(header, SCMI_ERR_PARAMS);
            return if response.len() <= capacity {
                response
            } else {
                Vec::new()
            };
        }
        if !self.protocols.contains(&header.protocol_id) {
            let response = response_for(header, SCMI_ERR_SUPPORT);
            return if response.len() <= capacity {
                response
            } else {
                Vec::new()
            };
        }
        let result = match header.protocol_id {
            SCMI_PROTO_ID_BASE => self.base_request(header.msg_id, request, header),
            SCMI_PROTO_ID_CLOCK => self.clock_request(header.msg_id, request, header),
            SCMI_PROTO_ID_RESET => self.reset_request(header.msg_id, request, header),
            SCMI_PROTO_ID_POWER => self.power_request(header.msg_id, request, header),
            _ => Err(SCMI_ERR_SUPPORT),
        };
        let response = match result {
            Ok(response) => response,
            Err(status) => response_for(header, status),
        };
        if response.len() <= capacity {
            response
        } else {
            let range = response_for(header, SCMI_ERR_RANGE);
            if range.len() <= capacity {
                range
            } else {
                Vec::new()
            }
        }
    }

    fn process_queue(&mut self) {
        let Some(mut queue) = self.queue.take() else {
            return;
        };
        let Some(handle) = self.handle.as_ref().cloned() else {
            self.queue = Some(queue);
            return;
        };
        let mem = handle.guest_memory();
        let inst = handle.zone_instance();
        let dev_id = handle.device_instance_id();
        let mut processed = false;

        loop {
            let chain = match queue.pop_chain(mem, inst, dev_id) {
                Ok(Some(chain)) => chain,
                Ok(None) => break,
                Err(err) => {
                    log_error(&format!("SCMI queue error: {err}"));
                    break;
                }
            };
            let mut request = Vec::new();
            let mut request_too_large = false;
            for seg in &chain.readable {
                match mem.acquire_dma(inst, dev_id, seg.addr, seg.len as usize, DmaAccess::Read) {
                    Ok(dma) => {
                        if request.len() + dma.len() > SCMI_MAX_BUFFER_SIZE {
                            request_too_large = true;
                            break;
                        }
                        request.extend_from_slice(dma.as_slice());
                    }
                    Err(_) => {
                        request_too_large = true;
                        break;
                    }
                }
            }
            let capacity = chain
                .writable
                .iter()
                .map(|seg| seg.len as usize)
                .sum::<usize>();
            let response = if request_too_large {
                Vec::new()
            } else {
                self.handle_request(&request, capacity)
            };
            let mut written = 0usize;
            for seg in &chain.writable {
                if written == response.len() {
                    break;
                }
                if let Ok(mut dma) =
                    mem.acquire_dma(inst, dev_id, seg.addr, seg.len as usize, DmaAccess::Write)
                {
                    let take = (response.len() - written).min(dma.len());
                    dma.as_mut_slice()[..take].copy_from_slice(&response[written..written + take]);
                    written += take;
                }
            }
            match queue.push_used(mem, inst, dev_id, chain.head_index, written as u32) {
                Ok(_) => {
                    processed = true;
                    if written < response.len() {
                        log_error("SCMI response did not fit in writable descriptors");
                    }
                }
                Err(err) => {
                    log_error(&format!("SCMI push_used failed: {err}"));
                    break;
                }
            }
        }

        self.queue = Some(queue);
        if processed {
            handle.signal_used(SCMI_QUEUE_TX);
        }
    }
}

impl VirtioDevice for VirtioScmi {
    fn device_id(&self) -> u32 {
        device_id::SCMI
    }

    fn num_queues(&self) -> u16 {
        SCMI_MAX_QUEUES
    }

    fn queue_max_size(&self, _queue_index: u16) -> u16 {
        SCMI_QUEUE_MAX_SIZE
    }

    fn device_features(&self) -> FeatureSet {
        FeatureSet::EMPTY.with_bit(feature::VERSION_1)
    }

    fn read_config(&self, _offset: u64, data: &mut [u8]) {
        data.fill(0);
    }

    fn write_config(&mut self, _offset: u64, _data: &[u8]) {}

    fn activate(
        &mut self,
        handle: Arc<dyn VirtioTransportHandle>,
        queues: Vec<VirtQueue>,
    ) -> Result<(), VirtioError> {
        let queue = queues
            .into_iter()
            .find(|queue| queue.index() == SCMI_QUEUE_TX)
            .ok_or(VirtioError::DeviceState("SCMI queue 0 missing"))?;
        self.queue = Some(queue);
        self.handle = Some(handle);
        Ok(())
    }

    fn notify_queue(&mut self, queue_index: u16, _data: NotifyData) -> Result<(), VirtioError> {
        if queue_index == SCMI_QUEUE_TX {
            self.process_queue();
            Ok(())
        } else {
            Ok(())
        }
    }

    fn reset(&mut self) {
        self.queue = None;
        self.handle = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_device() -> VirtioScmi {
        let fd: std::os::fd::OwnedFd = std::fs::File::open("/dev/null").unwrap().into();
        VirtioScmi::new(Arc::new(HvisorDev::from_fd(fd)), 1, vec![], vec![], vec![])
    }

    fn request(protocol: u8, msg_id: u8, token: u16, payload: &[u8]) -> Vec<u8> {
        let raw = (msg_id as u32 & 0xff)
            | ((protocol as u32 & 0xff) << 10)
            | ((token as u32 & 0x3ff) << 18);
        let mut out = raw.to_le_bytes().to_vec();
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn header_roundtrip_preserves_token_and_protocol() {
        let bytes = request(SCMI_PROTO_ID_BASE, SCMI_COMMON_MSG_VERSION, 0x123, &[]);
        let header = ScmiHeader::parse(&bytes).unwrap();
        assert_eq!(header.msg_id, SCMI_COMMON_MSG_VERSION);
        assert_eq!(header.msg_type, 0);
        assert_eq!(header.protocol_id, SCMI_PROTO_ID_BASE);
        assert_eq!(header.token, 0x123);
        assert_eq!(&header.response_prefix()[..], &bytes[..4]);
    }

    #[test]
    fn base_version_and_protocol_attributes() {
        let device = test_device();
        let version = device.handle_request(
            &request(SCMI_PROTO_ID_BASE, SCMI_COMMON_MSG_VERSION, 1, &[]),
            64,
        );
        assert_eq!(u32::from_le_bytes(version[4..8].try_into().unwrap()), 0);
        assert_eq!(
            u32::from_le_bytes(version[8..12].try_into().unwrap()),
            SCMI_BASE_VERSION
        );

        let attributes = device.handle_request(
            &request(
                SCMI_PROTO_ID_BASE,
                SCMI_COMMON_MSG_PROTOCOL_ATTRIBUTES,
                2,
                &[],
            ),
            64,
        );
        assert_eq!(attributes[8], 1);
        assert_eq!(attributes[9], 1);

        let list = device.handle_request(
            &request(
                SCMI_PROTO_ID_BASE,
                SCMI_BASE_MSG_DISCOVER_LIST_PROTOCOLS,
                3,
                &0u32.to_le_bytes(),
            ),
            64,
        );
        assert_eq!(u32::from_le_bytes(list[8..12].try_into().unwrap()), 1);
        assert_eq!(list[12], SCMI_PROTO_ID_BASE);
    }

    #[test]
    fn unsupported_protocol_returns_support_error() {
        let device = test_device();
        let response = device.handle_request(
            &request(SCMI_PROTO_ID_CLOCK, SCMI_COMMON_MSG_VERSION, 4, &[]),
            64,
        );
        assert_eq!(
            i32::from_le_bytes(response[4..8].try_into().unwrap()),
            SCMI_ERR_SUPPORT
        );
    }
}
