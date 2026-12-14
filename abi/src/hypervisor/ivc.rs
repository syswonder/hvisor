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

use crate::hypervisor::config::{HvIvcConfig, CONFIG_MAX_IVC_CONFIGS};

/// Per-zone IVC metadata returned by `HyperCallCode::HvIvcInfo`.
///
/// Naturally packed (zero padding bytes) to match the historical packed wire format.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct IvcInfo {
    pub len: u64,
    pub ivc_ct_ipas: [u64; CONFIG_MAX_IVC_CONFIGS],
    pub ivc_shmem_ipas: [u64; CONFIG_MAX_IVC_CONFIGS],
    pub ivc_ids: [u32; CONFIG_MAX_IVC_CONFIGS],
    pub ivc_irqs: [u32; CONFIG_MAX_IVC_CONFIGS],
}

impl From<&[HvIvcConfig]> for IvcInfo {
    fn from(configs: &[HvIvcConfig]) -> Self {
        let mut ivc_ids = [0; CONFIG_MAX_IVC_CONFIGS];
        let mut ivc_ct_ipas = [0; CONFIG_MAX_IVC_CONFIGS];
        let mut ivc_shmem_ipas = [0; CONFIG_MAX_IVC_CONFIGS];
        let mut ivc_irqs = [0; CONFIG_MAX_IVC_CONFIGS];
        let count = configs.len().min(CONFIG_MAX_IVC_CONFIGS);
        let mut i = 0;
        while i < count {
            let config = &configs[i];
            ivc_ids[i] = config.ivc_id;
            ivc_ct_ipas[i] = config.control_table_ipa;
            ivc_shmem_ipas[i] = config.shared_mem_ipa;
            ivc_irqs[i] = config.interrupt_num;
            i += 1;
        }
        Self {
            len: count as u64,
            ivc_ct_ipas,
            ivc_shmem_ipas,
            ivc_ids,
            ivc_irqs,
        }
    }
}

/// MMIO layout of an IVC control table page.
///
/// Naturally packed (six contiguous `u32` registers, zero padding bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HvIvcControlTable {
    pub ivc_id: u32,
    pub max_peers: u32,
    pub rw_sec_size: u32,
    pub out_sec_size: u32,
    pub peer_id: u32,
    pub ipi_invoke: u32,
}

#[cfg(test)]
const _: () = assert!(core::mem::size_of::<IvcInfo>() == 56);
#[cfg(test)]
const _: () = assert!(core::mem::size_of::<HvIvcControlTable>() == 24);
