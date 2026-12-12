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

use crate::hypervisor::config::{ZoneInfo, CONFIG_MAX_IVC_CONFIGS};

/// Argument for `HVISOR_DEASSERT_IRQ`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvIrqLineArgs {
    pub zone_id: u32,
    pub irq_id: u32,
}

/// Argument for `HVISOR_LOAD_IMAGE`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvLoadImageArgs {
    pub user_buffer: u64,
    pub size: u64,
    pub load_paddr: u64,
}

/// Argument for `HVISOR_ZONE_LIST`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HvZoneListArgs {
    pub cnt: u64,
    pub zones: *mut ZoneInfo,
}

/// Argument for `HVISOR_ZONE_OWNER_ACTIVE`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvZoneOwnerArgs {
    pub zone_id: u32,
    pub zone_generation: u32,
}

/// Argument for `HVISOR_IVC_USER_INFO`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvIvcUserInfo {
    pub len: i32,
    pub ivc_ids: [i32; CONFIG_MAX_IVC_CONFIGS],
}
