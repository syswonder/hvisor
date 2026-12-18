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

//! Guest-visible VirtIO transport interface definitions.
//!
//! These are protocol layout/constant definitions shared by hvisor and its
//! VirtIO backends. They are not a state machine, allocator, or device model.
//! The module is intentionally excluded from the generated C header until the
//! C-visible naming/export policy is settled.

pub mod backend;
pub mod mmio;
pub mod pci;
pub mod queue;
pub mod spec;

pub use mmio::*;
pub use pci::*;
pub use queue::*;
pub use spec::*;
