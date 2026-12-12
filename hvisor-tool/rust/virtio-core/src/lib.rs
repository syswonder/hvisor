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

//! Transport-independent VirtIO v1.4 core for hvisor backends.

pub mod mmio;
pub mod pci;
pub mod queue;
pub mod spec;
pub mod transport;
pub mod zone;

pub use mmio::{MmioIrqSink, MmioTransport};
pub use pci::{PciIrqSink, PciTransport, VIRTIO_MSI_NO_VECTOR};
pub use queue::{DescSegment, DescriptorChain, VirtQueue};
pub use spec::{
    device_id, feature, DeviceStatus, DmaAccess, FeatureSet, NotifyData, QueueConfig, ShmRegion,
    VirtioError,
};
pub use transport::{VirtioDevice, VirtioTransportHandle};
pub use zone::{DmaSlice, GuestMemory, ZoneInstance, ZoneLease, ZoneMemRegion, ZoneMemoryTable};
