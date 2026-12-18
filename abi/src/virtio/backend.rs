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

//! hvisor-specific VirtIO backend protocol.
//!
//! This is not the guest-visible VirtIO ABI and it is not part of the VirtIO
//! specification. It is the control-plane protocol between hvisor's VirtIO
//! transport and a VirtIO backend (the zone0 daemon today, and a service-zone
//! backend later).
//!
//! The transport owns the guest-visible transport state and forwards only
//! semantic events. The backend owns the virtqueue data plane and device
//! models. In particular, the backend must not access a queue unless the
//! transport reports `READY` and has sent `ACTIVATE` (DRIVER_OK).
//!
//! Messages are fixed-size. `sequence` matches request/response pairs;
//! asynchronous backend events and fire-and-forget notifications use sequence
//! 0. A backend replies with `ACK` (or a specific response op) to every control
//! request that does not already define a dedicated response; replies echo the
//! request sequence. `instance` identifies the zone lifecycle, `device_epoch`
//! identifies one activation/reset of a device, and `queue_epoch` identifies one
//! ready-state lifetime of a queue. Stale instances, devices, and queues must be
//! rejected by the backend and stale events must be dropped by hvisor.
//!
//! Messages for one `(instance, device_epoch)` must be processed in delivery
//! order. In particular, `FEATURES_ACCEPTED` precedes any `QUEUE_CONFIG`,
//! `ACTIVATE` precedes any `QUEUE_NOTIFY` or completion, and a queue with the
//! `READY` flag clear must not be accessed.
//!
//! The message layout is a 40-byte header plus a 96-byte payload. ABI v1 is
//! defined for 64-bit little-endian targets; all multi-byte fields use native
//! (little-endian) representation. The message has no implicit padding and
//! constructors must zero-initialize the payload before selecting a variant.
//! `COMPLETION` carries a nonzero sequence and may be retried until hvisor
//! acknowledges it with a request-direction `COMPLETION_ACK` carrying the same
//! sequence and a status; hvisor must acknowledge every received completion,
//! including one dropped as stale, so the backend can stop retrying. Hvisor's
//! interrupt status makes repeated delivery idempotent. The backend applies
//! the VirtIO notification-suppression rules itself; hvisor does not inspect
//! the rings and only maps `COMPLETION` to guest interrupt state.
//!
//! Config-access responses carry the backend's `config_revision`; hvisor must
//! not expose a new config value to the guest until it has observed the
//! corresponding revision transition. `VIRTIO_F_SUSPEND` is not advertised by
//! the current transport and must not be accepted from a backend.

/// Backend protocol ABI version.
pub const VIRTIO_BACKEND_ABI_VERSION: u16 = 1;

/// Maximum number of queues a backend may expose in one device.
pub const VIRTIO_BACKEND_MAX_QUEUES: usize = 32;

/// Maximum number of 32-bit feature banks carried in a descriptor/features
/// message.
pub const VIRTIO_BACKEND_FEATURE_BANKS: usize = 4;

/// Maximum number of bytes in one device-config access message.
pub const VIRTIO_BACKEND_CONFIG_ACCESS_MAX: usize = 8;

/// Size of the fixed message payload.
pub const VIRTIO_BACKEND_PAYLOAD_SIZE: usize = 96;

/// Size of the fixed message header.
pub const VIRTIO_BACKEND_HEADER_SIZE: usize = 40;

/// Size of a complete wire message.
pub const VIRTIO_BACKEND_MESSAGE_SIZE: usize =
    VIRTIO_BACKEND_HEADER_SIZE + VIRTIO_BACKEND_PAYLOAD_SIZE;

/// A zone instance. Reusing a zone ID after shutdown/restart creates a new
/// generation and invalidates all earlier backend state.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtioBackendZoneInstance {
    pub zone_id: u32,
    pub generation: u32,
}

/// Addressing and lifecycle identity for one backend device.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtioBackendTarget {
    pub instance: VirtioBackendZoneInstance,
    pub device_id: u32,
    pub device_epoch: u32,
}

/// Message direction/operation codes. Request codes are in 0x0001..=0x0fff;
/// backend event/response codes are in 0x1001..=0x1fff.
pub mod op {
    pub const GET_DESCRIPTOR: u16 = 0x0001;
    pub const FEATURES_ACCEPTED: u16 = 0x0002;
    pub const QUEUE_CONFIG: u16 = 0x0003;
    pub const ACTIVATE: u16 = 0x0004;
    pub const QUEUE_NOTIFY: u16 = 0x0005;
    pub const CONFIG_READ: u16 = 0x0006;
    pub const CONFIG_WRITE: u16 = 0x0007;
    pub const QUEUE_RESET: u16 = 0x0008;
    pub const DEVICE_RESET: u16 = 0x0009;
    pub const DRAIN: u16 = 0x000a;
    pub const CLOSE: u16 = 0x000b;
    pub const COMPLETION_ACK: u16 = 0x000c;

    pub const DESCRIPTOR: u16 = 0x1001;
    pub const CONFIG_READ_RESPONSE: u16 = 0x1002;
    pub const COMPLETION: u16 = 0x1003;
    pub const CONFIG_CHANGED: u16 = 0x1004;
    pub const NEEDS_RESET: u16 = 0x1005;
    pub const DRAIN_ACK: u16 = 0x1006;
    pub const CONFIG_WRITE_ACK: u16 = 0x1007;
    pub const ACK: u16 = 0x1008;
}

/// Backend response status.
pub mod status {
    pub const OK: u16 = 0;
    pub const INVALID_ARGUMENT: u16 = 1;
    pub const UNSUPPORTED: u16 = 2;
    pub const STALE_INSTANCE: u16 = 3;
    pub const NOT_READY: u16 = 4;
    pub const BUSY: u16 = 5;
    pub const IO_ERROR: u16 = 6;
}

/// Queue configuration flags.
pub mod queue_flags {
    pub const READY: u16 = 1;
}

/// Fixed message header shared by requests and backend events.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtioBackendHeader {
    pub abi_version: u16,
    pub op: u16,
    pub status: u16,
    pub flags: u16,
    pub sequence: u32,
    pub target: VirtioBackendTarget,
    pub queue_index: u16,
    pub queue_reserved: u16,
    pub queue_epoch: u32,
    pub reserved: u32,
}

/// Device descriptor returned by the backend. `device_id` is carried in the
/// header target, the vendor id is in the descriptor, and `config_revision` is
/// the initial configuration revision used by config reads and writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtioBackendDeviceDescriptor {
    pub vendor_id: u32,
    pub features: [u32; VIRTIO_BACKEND_FEATURE_BANKS],
    pub num_queues: u16,
    pub reserved: u16,
    pub config_len: u32,
    pub config_revision: u32,
    pub queue_max_sizes: [u16; VIRTIO_BACKEND_MAX_QUEUES],
}

/// Queue configuration sent to the backend when the guest marks a queue ready
/// or unready. Addresses are guest-physical addresses.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtioBackendQueueConfig {
    pub size: u16,
    pub flags: u16,
    pub reserved: u32,
    pub desc: u64,
    pub avail: u64,
    pub used: u64,
}

/// Queue notification data. The target queue and queue epoch are in the
/// header.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtioBackendQueueNotify {
    pub data: u32,
}

/// Accepted driver feature bits (after FEATURES_OK negotiation).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtioBackendFeatures {
    pub features: [u32; VIRTIO_BACKEND_FEATURE_BANKS],
}

/// Device-config access request/response payload. Requests carry the last
/// revision observed by hvisor; responses carry the revision of the returned
/// bytes. `CONFIG_WRITE_ACK` carries the new revision. Hvisor must update the
/// guest-visible ConfigGeneration before exposing bytes from a newer revision;
/// the backend must not change configuration without a corresponding revision.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtioBackendConfigAccess {
    pub offset: u32,
    pub len: u16,
    pub is_write: u8,
    pub reserved: u8,
    pub config_revision: u32,
    pub data: [u8; VIRTIO_BACKEND_CONFIG_ACCESS_MAX],
}

/// Device-config-changed event payload.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtioBackendConfigChanged {
    pub config_revision: u32,
}

/// Empty payload for messages with no body.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VirtioBackendEmpty {
    pub reserved: [u8; 8],
}

/// Tagged payload union. The active variant is selected by `header.op`.
///
/// The `raw` variant is the zero-initialized backing storage. Protocol
/// constructors initialize `raw` and then write the selected variant so that
/// all message bytes are defined.
#[repr(C)]
#[derive(Clone, Copy)]
pub union VirtioBackendPayload {
    pub descriptor: VirtioBackendDeviceDescriptor,
    pub queue_config: VirtioBackendQueueConfig,
    pub queue_notify: VirtioBackendQueueNotify,
    pub features: VirtioBackendFeatures,
    pub config: VirtioBackendConfigAccess,
    pub config_changed: VirtioBackendConfigChanged,
    pub empty: VirtioBackendEmpty,
    pub raw: [u8; VIRTIO_BACKEND_PAYLOAD_SIZE],
}

/// Fixed-size backend protocol message.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VirtioBackendMsg {
    pub header: VirtioBackendHeader,
    pub payload: VirtioBackendPayload,
}
