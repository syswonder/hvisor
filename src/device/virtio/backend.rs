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

//! Constructors for hvisor's VirtIO backend protocol messages.
//!
//! The transport uses these helpers when it is connected to a remote backend.
//! The ABI types live in `hvisor-abi::virtio::backend`; this module only maps
//! hvisor's internal values to those fixed-size wire messages.

use hvisor_abi::virtio::backend::{
    op, queue_flags, status, VirtioBackendConfigAccess, VirtioBackendConfigChanged,
    VirtioBackendDeviceDescriptor, VirtioBackendFeatures, VirtioBackendHeader, VirtioBackendMsg,
    VirtioBackendPayload, VirtioBackendQueueConfig, VirtioBackendQueueNotify, VirtioBackendTarget,
    VIRTIO_BACKEND_ABI_VERSION, VIRTIO_BACKEND_CONFIG_ACCESS_MAX, VIRTIO_BACKEND_FEATURE_BANKS,
    VIRTIO_BACKEND_PAYLOAD_SIZE,
};

use super::spec::{FeatureSet, NotifyData, QueueConfig};

fn empty_payload() -> VirtioBackendPayload {
    VirtioBackendPayload {
        raw: [0; VIRTIO_BACKEND_PAYLOAD_SIZE],
    }
}

fn message(
    op: u16,
    target: VirtioBackendTarget,
    queue_index: u16,
    queue_epoch: u32,
    sequence: u32,
    status: u16,
    payload: VirtioBackendPayload,
) -> VirtioBackendMsg {
    VirtioBackendMsg {
        header: VirtioBackendHeader {
            abi_version: VIRTIO_BACKEND_ABI_VERSION,
            op,
            status,
            flags: 0,
            sequence,
            target,
            queue_index,
            queue_reserved: 0,
            queue_epoch,
            reserved: 0,
        },
        payload,
    }
}

fn feature_banks(features: &FeatureSet) -> [u32; VIRTIO_BACKEND_FEATURE_BANKS] {
    let mut banks = [0u32; VIRTIO_BACKEND_FEATURE_BANKS];
    for (index, bank) in banks.iter_mut().enumerate() {
        *bank = features.bank(index);
    }
    banks
}

fn config_payload(
    offset: u32,
    len: u16,
    is_write: u8,
    config_revision: u32,
    data: &[u8],
) -> VirtioBackendPayload {
    let mut payload = empty_payload();
    let mut access = VirtioBackendConfigAccess {
        offset,
        len: len.min(VIRTIO_BACKEND_CONFIG_ACCESS_MAX as u16),
        is_write,
        reserved: 0,
        config_revision,
        data: [0; VIRTIO_BACKEND_CONFIG_ACCESS_MAX],
    };
    for (dst, src) in access
        .data
        .iter_mut()
        .zip(data.iter().take(VIRTIO_BACKEND_CONFIG_ACCESS_MAX))
    {
        *dst = *src;
    }
    payload.config = access;
    payload
}

/// Build the descriptor request sent when a backend device is attached.
pub fn msg_get_descriptor(target: VirtioBackendTarget, sequence: u32) -> VirtioBackendMsg {
    message(
        op::GET_DESCRIPTOR,
        target,
        0,
        0,
        sequence,
        status::OK,
        empty_payload(),
    )
}

/// Build a descriptor response. The descriptor carries the backend's offered
/// features, queue count, queue limits and device-config size.
pub fn msg_descriptor(
    target: VirtioBackendTarget,
    sequence: u32,
    descriptor: VirtioBackendDeviceDescriptor,
) -> VirtioBackendMsg {
    let mut payload = empty_payload();
    payload.descriptor = descriptor;
    message(op::DESCRIPTOR, target, 0, 0, sequence, status::OK, payload)
}

/// Build a descriptor error response.
pub fn msg_descriptor_error(
    target: VirtioBackendTarget,
    sequence: u32,
    response_status: u16,
) -> VirtioBackendMsg {
    message(
        op::DESCRIPTOR,
        target,
        0,
        0,
        sequence,
        response_status,
        empty_payload(),
    )
}

/// Build a features-accepted message. This must be sent before ACTIVATE so the
/// backend knows the driver's final feature set.
pub fn msg_features_accepted(
    target: VirtioBackendTarget,
    sequence: u32,
    features: &FeatureSet,
) -> VirtioBackendMsg {
    let mut payload = empty_payload();
    payload.features = VirtioBackendFeatures {
        features: feature_banks(features),
    };
    message(
        op::FEATURES_ACCEPTED,
        target,
        0,
        0,
        sequence,
        status::OK,
        payload,
    )
}

/// Build a queue-config message. The ready bit is carried in `flags`; the
/// queue epoch comes from the transport's queue config.
pub fn msg_queue_config(
    target: VirtioBackendTarget,
    sequence: u32,
    config: &QueueConfig,
) -> VirtioBackendMsg {
    let flags = if config.ready { queue_flags::READY } else { 0 };
    let mut payload = empty_payload();
    payload.queue_config = VirtioBackendQueueConfig {
        size: config.size,
        flags,
        reserved: 0,
        desc: config.desc,
        avail: config.avail,
        used: config.used,
    };
    message(
        op::QUEUE_CONFIG,
        target,
        config.index,
        config.epoch,
        sequence,
        status::OK,
        payload,
    )
}

/// Build the ACTIVATE message sent when the guest sets DRIVER_OK.
pub fn msg_activate(target: VirtioBackendTarget, sequence: u32) -> VirtioBackendMsg {
    message(
        op::ACTIVATE,
        target,
        0,
        0,
        sequence,
        status::OK,
        empty_payload(),
    )
}

/// Build a queue notification. The transport only sends this after ACTIVATE
/// and for a queue whose ready bit is set.
pub fn msg_queue_notify(target: VirtioBackendTarget, data: NotifyData) -> VirtioBackendMsg {
    let mut payload = empty_payload();
    payload.queue_notify = VirtioBackendQueueNotify { data: data.raw };
    message(
        op::QUEUE_NOTIFY,
        target,
        data.queue_index,
        data.queue_epoch,
        0,
        status::OK,
        payload,
    )
}

/// Build a device-config read request.
pub fn msg_config_read(
    target: VirtioBackendTarget,
    sequence: u32,
    offset: u32,
    len: u16,
    config_revision: u32,
) -> VirtioBackendMsg {
    message(
        op::CONFIG_READ,
        target,
        0,
        0,
        sequence,
        status::OK,
        config_payload(offset, len, 0, config_revision, &[]),
    )
}

/// Build a device-config write request.
pub fn msg_config_write(
    target: VirtioBackendTarget,
    sequence: u32,
    offset: u32,
    data: &[u8],
    config_revision: u32,
) -> VirtioBackendMsg {
    message(
        op::CONFIG_WRITE,
        target,
        0,
        0,
        sequence,
        status::OK,
        config_payload(
            offset,
            data.len().min(VIRTIO_BACKEND_CONFIG_ACCESS_MAX) as u16,
            1,
            config_revision,
            data,
        ),
    )
}

/// Build a device-config write acknowledgement.
pub fn msg_config_write_ack(
    target: VirtioBackendTarget,
    sequence: u32,
    response_status: u16,
    config_revision: u32,
) -> VirtioBackendMsg {
    let mut payload = empty_payload();
    payload.config_changed = VirtioBackendConfigChanged { config_revision };
    message(
        op::CONFIG_WRITE_ACK,
        target,
        0,
        0,
        sequence,
        response_status,
        payload,
    )
}

/// Build a device-config read response.
pub fn msg_config_read_response(
    target: VirtioBackendTarget,
    sequence: u32,
    offset: u32,
    data: &[u8],
    config_revision: u32,
    response_status: u16,
) -> VirtioBackendMsg {
    message(
        op::CONFIG_READ_RESPONSE,
        target,
        0,
        0,
        sequence,
        response_status,
        config_payload(
            offset,
            data.len().min(VIRTIO_BACKEND_CONFIG_ACCESS_MAX) as u16,
            0,
            config_revision,
            data,
        ),
    )
}

/// Build a queue-reset request.
pub fn msg_queue_reset(
    target: VirtioBackendTarget,
    sequence: u32,
    queue: u16,
    queue_epoch: u32,
) -> VirtioBackendMsg {
    message(
        op::QUEUE_RESET,
        target,
        queue,
        queue_epoch,
        sequence,
        status::OK,
        empty_payload(),
    )
}

/// Build a full-device reset request.
pub fn msg_device_reset(target: VirtioBackendTarget, sequence: u32) -> VirtioBackendMsg {
    message(
        op::DEVICE_RESET,
        target,
        0,
        0,
        sequence,
        status::OK,
        empty_payload(),
    )
}

/// Build a drain request. The backend must stop accessing queues and
/// acknowledge with DRAIN_ACK before hvisor tears the zone down.
pub fn msg_drain(target: VirtioBackendTarget, sequence: u32) -> VirtioBackendMsg {
    message(
        op::DRAIN,
        target,
        0,
        0,
        sequence,
        status::OK,
        empty_payload(),
    )
}

/// Build a drain acknowledgement.
pub fn msg_drain_ack(
    target: VirtioBackendTarget,
    sequence: u32,
    response_status: u16,
) -> VirtioBackendMsg {
    message(
        op::DRAIN_ACK,
        target,
        0,
        0,
        sequence,
        response_status,
        empty_payload(),
    )
}

/// Build a close/release request.
pub fn msg_close(target: VirtioBackendTarget, sequence: u32) -> VirtioBackendMsg {
    message(
        op::CLOSE,
        target,
        0,
        0,
        sequence,
        status::OK,
        empty_payload(),
    )
}

/// Build a generic acknowledgement for a control request. The sequence echoes
/// the request; `response_status` carries OK or a backend error.
pub fn msg_ack(
    target: VirtioBackendTarget,
    sequence: u32,
    response_status: u16,
) -> VirtioBackendMsg {
    message(
        op::ACK,
        target,
        0,
        0,
        sequence,
        response_status,
        empty_payload(),
    )
}

/// Build a completion acknowledgement from hvisor to the backend. Hvisor must
/// send this for every received COMPLETION, including stale ones, echoing the
/// event sequence and reporting whether it was accepted.
pub fn msg_completion_ack(
    target: VirtioBackendTarget,
    queue: u16,
    queue_epoch: u32,
    sequence: u32,
    response_status: u16,
) -> VirtioBackendMsg {
    message(
        op::COMPLETION_ACK,
        target,
        queue,
        queue_epoch,
        sequence,
        response_status,
        empty_payload(),
    )
}

/// Build a backend queue-completion event. hvisor converts this into the
/// guest interrupt status; the backend has already written the used ring and
/// applied the VirtIO notification-suppression rules.
pub fn msg_completion(
    target: VirtioBackendTarget,
    queue: u16,
    queue_epoch: u32,
    sequence: u32,
) -> VirtioBackendMsg {
    message(
        op::COMPLETION,
        target,
        queue,
        queue_epoch,
        sequence,
        status::OK,
        empty_payload(),
    )
}

/// Build a backend config-changed event.
pub fn msg_config_changed(target: VirtioBackendTarget, config_revision: u32) -> VirtioBackendMsg {
    let mut payload = empty_payload();
    payload.config_changed = VirtioBackendConfigChanged { config_revision };
    message(op::CONFIG_CHANGED, target, 0, 0, 0, status::OK, payload)
}

/// Build a backend device-needs-reset event.
pub fn msg_needs_reset(target: VirtioBackendTarget) -> VirtioBackendMsg {
    message(
        op::NEEDS_RESET,
        target,
        0,
        0,
        0,
        status::OK,
        empty_payload(),
    )
}
