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

/// Hypercall numbers shared between hvisor and root/guest callers.
#[repr(u64)]
#[derive(Debug, Eq, PartialEq, Copy, Clone)]
pub enum HyperCallCode {
    HvVirtioInit = 0,
    HvVirtioInjectIrq = 1,
    HvZoneStart = 2,
    HvZoneShutdown = 3,
    HvZoneList = 4,
    HvIvcInfo = 5,
    HvConfigCheck = 6,
    HvVirtioPCI = 7,
    HvZoneSetBootMode = 8,
    HvGetEcamBase = 9,
    HvClearInjectIrq = 11,
    HvZoneResolveRam = 12,
    HvZoneOwnerActive = 13,
    HvVirtioGetIrq = 86,
}

impl TryFrom<u64> for HyperCallCode {
    type Error = u64;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::HvVirtioInit),
            1 => Ok(Self::HvVirtioInjectIrq),
            2 => Ok(Self::HvZoneStart),
            3 => Ok(Self::HvZoneShutdown),
            4 => Ok(Self::HvZoneList),
            5 => Ok(Self::HvIvcInfo),
            6 => Ok(Self::HvConfigCheck),
            7 => Ok(Self::HvVirtioPCI),
            8 => Ok(Self::HvZoneSetBootMode),
            9 => Ok(Self::HvGetEcamBase),
            11 => Ok(Self::HvClearInjectIrq),
            12 => Ok(Self::HvZoneResolveRam),
            13 => Ok(Self::HvZoneOwnerActive),
            86 => Ok(Self::HvVirtioGetIrq),
            other => Err(other),
        }
    }
}

/// Identifies a specific instance of a zone across shutdown and restart.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvZoneInstance {
    pub zone_id: u32,
    pub zone_generation: u32,
}

/// Argument for resolving a guest RAM range through `HvZoneResolveRam`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HvZoneRamRequest {
    pub ipa: u64,
    pub len: u64,
    pub owner: HvZoneInstance,
    pub pa: u64,
}
