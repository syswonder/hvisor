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

//! VirtIO transport and backend interfaces.
//!
//! The guest-visible ABI lives in `hvisor-abi::virtio`. This module contains
//! only hvisor's implementation of the transport state machines and the
//! transport/backend boundary. Virtqueue data-plane processing and device
//! models belong to the backend.

pub mod spec;
pub mod transport;

pub mod mmio;

#[cfg(test)]
mod tests;
