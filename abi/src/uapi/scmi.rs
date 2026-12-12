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

use core::ffi::c_char;

// SCMI Clock Subcommands
pub const HVISOR_SCMI_CLOCK_GET_COUNT: u32 = 0x01;
pub const HVISOR_SCMI_CLOCK_GET_ATTRIBUTES: u32 = 0x02;
pub const HVISOR_SCMI_CLOCK_DESCRIBE_RATES: u32 = 0x03;
pub const HVISOR_SCMI_CLOCK_RATE_GET: u32 = 0x04;
pub const HVISOR_SCMI_CLOCK_RATE_SET: u32 = 0x05;
pub const HVISOR_SCMI_CLOCK_CONFIG_GET: u32 = 0x06;
pub const HVISOR_SCMI_CLOCK_CONFIG_SET: u32 = 0x07;
pub const HVISOR_SCMI_CLOCK_NAME_GET: u32 = 0x08;

// SCMI Reset Subcommands
pub const HVISOR_SCMI_RESET_GET_COUNT: u32 = 0x01;
pub const HVISOR_SCMI_RESET_RESET: u32 = 0x02;

// SCMI Power Subcommands
pub const HVISOR_SCMI_POWER_GET_COUNT: u32 = 0x01;
pub const HVISOR_SCMI_POWER_GET_ATTRIBUTES: u32 = 0x02;
pub const HVISOR_SCMI_POWER_STATE_SET: u32 = 0x03;
pub const HVISOR_SCMI_POWER_STATE_GET: u32 = 0x04;

// SCMI Power State Macros
pub const SCMI_POWER_STATE_GENERIC_ON: u32 = 0x0000_0000;
pub const SCMI_POWER_STATE_GENERIC_OFF: u32 = 0x4000_0000;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HvScmiClockAttr {
    pub clock_id: u32,
    pub enabled: u32,
    pub parent_id: u32,
    pub clock_name: [c_char; 64],
    pub is_valid: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvScmiClockRatesInfo {
    pub clock_id: u32,
    pub rate_index: u32,
    pub num_rates: u32,
    pub remaining: u32,
    pub rates: [u64; 8],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvScmiClockRateInfo {
    pub clock_id: u32,
    pub rate: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvScmiClockRateSetInfo {
    pub clock_id: u32,
    pub flags: u32,
    pub rate: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvScmiClockConfigInfo {
    pub clock_id: u32,
    pub flags: u32,
    pub config: u32,
    pub extended_config_val: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HvScmiClockNameInfo {
    pub clock_id: u32,
    pub name: [c_char; 64],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union HvScmiClockData {
    pub clock_count: u32,
    pub clock_attr: HvScmiClockAttr,
    pub clock_rates_info: HvScmiClockRatesInfo,
    pub clock_rate_info: HvScmiClockRateInfo,
    pub clock_rate_set_info: HvScmiClockRateSetInfo,
    pub clock_config_info: HvScmiClockConfigInfo,
    pub clock_name_info: HvScmiClockNameInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HvScmiClockArgs {
    pub subcmd: u32,
    pub data_len: u32,
    pub zone_id: u32,
    pub u: HvScmiClockData,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvScmiResetInfo {
    pub domain_id: u32,
    pub flags: u32,
    pub reset_state: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union HvScmiResetData {
    pub reset_count: u32,
    pub reset_info: HvScmiResetInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HvScmiResetArgs {
    pub subcmd: u32,
    pub data_len: u32,
    pub u: HvScmiResetData,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HvScmiPowerAttr {
    pub domain_id: u32,
    pub flags: u32,
    pub name: [c_char; 64],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvScmiPowerStateInfo {
    pub domain_id: u32,
    pub power_state: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union HvScmiPowerData {
    pub power_count: u32,
    pub power_attr: HvScmiPowerAttr,
    pub power_state_info: HvScmiPowerStateInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HvScmiPowerArgs {
    pub subcmd: u32,
    pub data_len: u32,
    pub zone_id: u32,
    pub u: HvScmiPowerData,
}
