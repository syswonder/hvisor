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

//! Shared ABI definitions between hvisor and hvisor-tool.
//!
//! This crate is `#![no_std]` and has zero external dependencies so it can be
//! shared across the bare-metal hypervisor, userspace tools, and generated C
//! headers (`abi/include/hvisor_abi.h`).
//!
//! Layout is split into three boundaries:
//! - `hypervisor`: cross-privilege hypervisor ABI (hypercalls, zone configs,
//!   virtio-mmio bridge, IVC).
//! - `uapi`: Linux kernel driver (`hvisor.ko` / `ivc.ko`) to userspace ioctl
//!   argument structures.
//! - `virtio`: guest-visible VirtIO transport interface definitions (register
//!   layouts, feature/status bits, virtqueue memory layout).

#![no_std]

pub mod hypervisor;
pub mod uapi;
/// cbindgen:ignore
pub mod virtio;

pub use hypervisor::*;
pub use uapi::*;
