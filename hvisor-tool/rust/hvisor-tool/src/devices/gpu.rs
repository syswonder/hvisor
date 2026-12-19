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

//! Transport-independent VirtIO GPU device backed by libdrm.
//!
//! The guest-visible 2D command set is implemented in this module.  DRM
//! operations are performed in the root zone (zone0); the display produced
//! there is what the backend exports to the non-root guest.

use core::ffi::{c_int, c_ulong, c_void};
use core::ptr::null_mut;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::slice;
use std::sync::Arc;

use hvisor_virtio_core::{
    device_id, feature, DmaAccess, DmaSlice, FeatureSet, NotifyData, VirtQueue, VirtioDevice,
    VirtioError, VirtioTransportHandle,
};

use crate::sys::linux::{log_error, log_info, mmap, munmap, MAP_SHARED, PROT_READ, PROT_WRITE};

const GPU_CONTROL_QUEUE: u16 = 0;
const GPU_CURSOR_QUEUE: u16 = 1;
const GPU_MAX_QUEUES: u16 = 2;
const GPU_QUEUE_MAX_SIZE: u16 = 256;
const GPU_MAX_SCANOUTS: u32 = 1;
const VIRTIO_GPU_MAX_SCANOUTS: usize = 16;
const VIRTIO_GPU_MAX_HOSTMEM: u64 = 512 * 1024 * 1024;

const VIRTIO_GPU_CMD_GET_DISPLAY_INFO: u32 = 0x0100;
const VIRTIO_GPU_CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
const VIRTIO_GPU_CMD_RESOURCE_UNREF: u32 = 0x0102;
const VIRTIO_GPU_CMD_SET_SCANOUT: u32 = 0x0103;
const VIRTIO_GPU_CMD_RESOURCE_FLUSH: u32 = 0x0104;
const VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
const VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const VIRTIO_GPU_CMD_RESOURCE_DETACH_BACKING: u32 = 0x0107;
const VIRTIO_GPU_CMD_GET_CAPSET_INFO: u32 = 0x0108;
const VIRTIO_GPU_CMD_GET_CAPSET: u32 = 0x0109;
const VIRTIO_GPU_CMD_GET_EDID: u32 = 0x010a;

const VIRTIO_GPU_RESP_OK_NODATA: u32 = 0x1100;
const VIRTIO_GPU_RESP_OK_DISPLAY_INFO: u32 = 0x1101;
const VIRTIO_GPU_RESP_ERR_UNSPEC: u32 = 0x1200;
const VIRTIO_GPU_RESP_ERR_OUT_OF_MEMORY: u32 = 0x1201;
const VIRTIO_GPU_RESP_ERR_INVALID_SCANOUT_ID: u32 = 0x1202;
const VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID: u32 = 0x1203;
const VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER: u32 = 0x1205;

const DRM_MODE_CONNECTED: c_int = 1;

const fn drm_iowr(nr: u32, size: usize) -> c_ulong {
    ((3u64 << 30) | ((size as u64) << 16) | (0x64u64 << 8) | ((nr & 0xff) as u64)) as c_ulong
}

#[repr(C)]
struct DrmModeCreateDumb {
    height: u32,
    width: u32,
    bpp: u32,
    flags: u32,
    handle: u32,
    pitch: u32,
    size: u64,
}

#[repr(C)]
struct DrmModeMapDumb {
    handle: u32,
    pad: u32,
    offset: u64,
}

#[repr(C)]
struct DrmModeDestroyDumb {
    handle: u32,
}

#[repr(C)]
struct DrmModeModeInfo {
    clock: u32,
    hdisplay: u16,
    hsync_start: u16,
    hsync_end: u16,
    htotal: u16,
    hskew: u16,
    vdisplay: u16,
    vsync_start: u16,
    vsync_end: u16,
    vtotal: u16,
    vscan: u16,
    vrefresh: u32,
    flags: u32,
    type_: u32,
    name: [i8; 32],
}

#[repr(C)]
struct DrmModeRes {
    count_fbs: c_int,
    fbs: *mut u32,
    count_crtcs: c_int,
    crtcs: *mut u32,
    count_connectors: c_int,
    connectors: *mut u32,
    count_encoders: c_int,
    encoders: *mut u32,
    min_width: u32,
    max_width: u32,
    min_height: u32,
    max_height: u32,
}

#[repr(C)]
struct DrmModeConnector {
    connector_id: u32,
    encoder_id: u32,
    connector_type: u32,
    connector_type_id: u32,
    connection: c_int,
    mm_width: u32,
    mm_height: u32,
    subpixel: c_int,
    count_modes: c_int,
    modes: *mut DrmModeModeInfo,
    count_props: c_int,
    props: *mut u32,
    prop_values: *mut u64,
    count_encoders: c_int,
    encoders: *mut u32,
}

#[repr(C)]
struct DrmModeEncoder {
    encoder_id: u32,
    encoder_type: u32,
    crtc_id: u32,
    possible_crtcs: u32,
    possible_clones: u32,
}

#[repr(C)]
struct DrmModeCrtc {
    crtc_id: u32,
    buffer_id: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    mode_valid: c_int,
    mode: DrmModeModeInfo,
    gamma_size: c_int,
}

#[link(name = "drm")]
extern "C" {
    fn drmModeGetResources(fd: c_int) -> *mut DrmModeRes;
    fn drmModeFreeResources(ptr: *mut DrmModeRes);
    fn drmModeGetConnector(fd: c_int, connector_id: u32) -> *mut DrmModeConnector;
    fn drmModeFreeConnector(ptr: *mut DrmModeConnector);
    fn drmModeGetEncoder(fd: c_int, encoder_id: u32) -> *mut DrmModeEncoder;
    fn drmModeFreeEncoder(ptr: *mut DrmModeEncoder);
    fn drmModeGetCrtc(fd: c_int, crtc_id: u32) -> *mut DrmModeCrtc;
    fn drmModeFreeCrtc(ptr: *mut DrmModeCrtc);
    fn drmModeAddFB(
        fd: c_int,
        width: u32,
        height: u32,
        depth: u8,
        bpp: u8,
        pitch: u32,
        bo_handle: u32,
        buf_id: *mut u32,
    ) -> c_int;
    fn drmModeRmFB(fd: c_int, buffer_id: u32) -> c_int;
    fn drmModeSetCrtc(
        fd: c_int,
        crtc_id: u32,
        buffer_id: u32,
        x: u32,
        y: u32,
        connectors: *mut u32,
        count: c_int,
        mode: *mut DrmModeModeInfo,
    ) -> c_int;
    fn drmIoctl(fd: c_int, request: c_ulong, arg: *mut c_void) -> c_int;
}

const DRM_IOCTL_MODE_CREATE_DUMB: c_ulong =
    drm_iowr(0xb2, core::mem::size_of::<DrmModeCreateDumb>());
const DRM_IOCTL_MODE_MAP_DUMB: c_ulong = drm_iowr(0xb3, core::mem::size_of::<DrmModeMapDumb>());
const DRM_IOCTL_MODE_DESTROY_DUMB: c_ulong =
    drm_iowr(0xb4, core::mem::size_of::<DrmModeDestroyDumb>());

#[derive(Clone, Copy)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Rect {
    fn from_bytes(buf: &[u8], offset: usize) -> Option<Self> {
        Some(Self {
            x: read_u32(buf, offset)?,
            y: read_u32(buf, offset + 4)?,
            width: read_u32(buf, offset + 8)?,
            height: read_u32(buf, offset + 12)?,
        })
    }

    fn fits(&self, width: u32, height: u32) -> bool {
        let x_ok = self.x.checked_add(self.width).map_or(false, |v| v <= width);
        let y_ok = self
            .y
            .checked_add(self.height)
            .map_or(false, |v| v <= height);
        x_ok && y_ok && self.width > 0 && self.height > 0
    }
}

fn read_u32(buf: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    if end > buf.len() {
        return None;
    }
    Some(u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ]))
}

fn read_u64(buf: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    if end > buf.len() {
        return None;
    }
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&buf[offset..end]);
    Some(u64::from_le_bytes(bytes))
}

fn write_u32(buf: &mut [u8], offset: usize, value: u32) {
    if let Some(slot) = buf.get_mut(offset..offset + 4) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
}

fn response_header(type_: u32) -> Vec<u8> {
    let mut response = vec![0u8; 24];
    write_u32(&mut response, 0, type_);
    response
}

fn ok_nodata() -> Vec<u8> {
    response_header(VIRTIO_GPU_RESP_OK_NODATA)
}

fn error_response(code: u32) -> Vec<u8> {
    response_header(code)
}

struct Framebuffer {
    fb_id: u32,
    dumb_handle: u32,
    dumb_size: u64,
    addr: *mut u8,
    width: u32,
    height: u32,
}

struct DrmDevice {
    file: File,
    connector: *mut DrmModeConnector,
    crtc: *mut DrmModeCrtc,
    encoder: *mut DrmModeEncoder,
    fb: Option<Framebuffer>,
}

unsafe impl Send for DrmDevice {}
unsafe impl Sync for DrmDevice {}

impl DrmDevice {
    fn new() -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/dri/card0")
            .map_err(|e| format!("open /dev/dri/card0: {e}"))?;
        let fd = file.as_raw_fd();
        let resources = unsafe { drmModeGetResources(fd) };
        if resources.is_null() {
            return Err("drmModeGetResources failed".into());
        }

        let mut connector = null_mut();
        for i in 0..unsafe { (*resources).count_connectors } {
            let id = unsafe { *(*resources).connectors.add(i as usize) };
            let candidate = unsafe { drmModeGetConnector(fd, id) };
            if candidate.is_null() {
                continue;
            }
            if unsafe { (*candidate).connection } == DRM_MODE_CONNECTED {
                connector = candidate;
                break;
            }
            unsafe { drmModeFreeConnector(candidate) };
        }
        if connector.is_null() {
            unsafe { drmModeFreeResources(resources) };
            return Err("no connected DRM connector".into());
        }
        let encoder = unsafe { drmModeGetEncoder(fd, (*connector).encoder_id) };
        if encoder.is_null() {
            unsafe {
                drmModeFreeConnector(connector);
                drmModeFreeResources(resources);
            }
            return Err("drmModeGetEncoder failed".into());
        }
        let crtc = unsafe { drmModeGetCrtc(fd, (*encoder).crtc_id) };
        if crtc.is_null() {
            unsafe {
                drmModeFreeEncoder(encoder);
                drmModeFreeConnector(connector);
                drmModeFreeResources(resources);
            }
            return Err("drmModeGetCrtc failed".into());
        }
        let _ = unsafe { drmModeFreeResources(resources) };
        log_info("virtio-gpu: DRM card initialized");
        Ok(Self {
            file,
            connector,
            crtc,
            encoder,
            fb: None,
        })
    }

    fn fd(&self) -> c_int {
        self.file.as_raw_fd()
    }

    fn connector_mode(&self) -> Result<*mut DrmModeModeInfo, String> {
        if unsafe { (*self.connector).count_modes } <= 0
            || unsafe { (*self.connector).modes }.is_null()
        {
            return Err("no connector mode".into());
        }
        Ok(unsafe { (*self.connector).modes })
    }

    fn destroy_fb(&self, fb: &Framebuffer) {
        unsafe {
            let _ = drmModeRmFB(self.fd(), fb.fb_id);
            if !fb.addr.is_null() {
                let _ = munmap(fb.addr as *mut c_void, fb.dumb_size as usize);
            }
            let mut destroy = DrmModeDestroyDumb {
                handle: fb.dumb_handle,
            };
            let _ = drmIoctl(
                self.fd(),
                DRM_IOCTL_MODE_DESTROY_DUMB,
                &mut destroy as *mut DrmModeDestroyDumb as *mut c_void,
            );
        }
    }

    fn destroy_framebuffer(&mut self) {
        if let Some(fb) = self.fb.take() {
            self.destroy_fb(&fb);
        }
    }

    fn ensure_framebuffer(&mut self, width: u32, height: u32) -> Result<(), String> {
        if let Some(fb) = self.fb.as_ref() {
            if fb.width == width && fb.height == height {
                return Ok(());
            }
        }
        self.destroy_framebuffer();
        let mut dumb = DrmModeCreateDumb {
            height,
            width,
            bpp: 32,
            flags: 0,
            handle: 0,
            pitch: 0,
            size: 0,
        };
        if unsafe {
            drmIoctl(
                self.fd(),
                DRM_IOCTL_MODE_CREATE_DUMB,
                &mut dumb as *mut DrmModeCreateDumb as *mut c_void,
            )
        } < 0
        {
            return Err("DRM_IOCTL_MODE_CREATE_DUMB failed".into());
        }
        let mut map = DrmModeMapDumb {
            handle: dumb.handle,
            pad: 0,
            offset: 0,
        };
        if unsafe {
            drmIoctl(
                self.fd(),
                DRM_IOCTL_MODE_MAP_DUMB,
                &mut map as *mut DrmModeMapDumb as *mut c_void,
            )
        } < 0
        {
            let mut destroy = DrmModeDestroyDumb {
                handle: dumb.handle,
            };
            unsafe {
                let _ = drmIoctl(
                    self.fd(),
                    DRM_IOCTL_MODE_DESTROY_DUMB,
                    &mut destroy as *mut DrmModeDestroyDumb as *mut c_void,
                );
            }
            return Err("DRM_IOCTL_MODE_MAP_DUMB failed".into());
        }
        let mut fb_id = 0;
        if unsafe {
            drmModeAddFB(
                self.fd(),
                dumb.width,
                dumb.height,
                24,
                32,
                dumb.pitch,
                dumb.handle,
                &mut fb_id,
            )
        } < 0
        {
            let mut destroy = DrmModeDestroyDumb {
                handle: dumb.handle,
            };
            unsafe {
                let _ = drmIoctl(
                    self.fd(),
                    DRM_IOCTL_MODE_DESTROY_DUMB,
                    &mut destroy as *mut DrmModeDestroyDumb as *mut c_void,
                );
            }
            return Err("drmModeAddFB failed".into());
        }
        let addr = unsafe {
            mmap(
                null_mut(),
                dumb.size as usize,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                self.fd(),
                map.offset as i64,
            )
        };
        if addr as isize == -1 || addr.is_null() {
            unsafe {
                let _ = drmModeRmFB(self.fd(), fb_id);
                let mut destroy = DrmModeDestroyDumb {
                    handle: dumb.handle,
                };
                let _ = drmIoctl(
                    self.fd(),
                    DRM_IOCTL_MODE_DESTROY_DUMB,
                    &mut destroy as *mut DrmModeDestroyDumb as *mut c_void,
                );
            }
            return Err("mmap DRM framebuffer failed".into());
        }
        self.fb = Some(Framebuffer {
            fb_id,
            dumb_handle: dumb.handle,
            dumb_size: dumb.size,
            addr: addr as *mut u8,
            width,
            height,
        });
        Ok(())
    }

    fn present(&self, fb_id: u32) -> Result<(), String> {
        if unsafe { (*self.connector).count_modes } <= 0 {
            return Err("no connector mode".into());
        }
        let mut connector_id = unsafe { (*self.connector).connector_id };
        let mode = unsafe { (*self.connector).modes };
        let crtc_id = unsafe { (*self.crtc).crtc_id };
        let ret =
            unsafe { drmModeSetCrtc(self.fd(), crtc_id, fb_id, 0, 0, &mut connector_id, 1, mode) };
        if ret < 0 {
            return Err("drmModeSetCrtc failed".into());
        }
        Ok(())
    }

    fn copy_and_present(
        &mut self,
        resource: &Resource,
        transfer_rect: Rect,
        transfer_offset: u64,
    ) -> Result<(), String> {
        self.ensure_framebuffer(resource.width, resource.height)?;
        let fb_id = {
            let fb = self.fb.as_mut().unwrap();
            if fb.addr.is_null() || fb.dumb_size < resource.hostmem {
                return Err("DRM framebuffer is smaller than resource".into());
            }
            let dest = unsafe { slice::from_raw_parts_mut(fb.addr, fb.dumb_size as usize) };
            resource.copy_rows(transfer_rect, transfer_offset, dest)?;
            fb.fb_id
        };
        self.present(fb_id)?;
        Ok(())
    }
}

impl Drop for DrmDevice {
    fn drop(&mut self) {
        self.destroy_framebuffer();
        unsafe {
            drmModeFreeCrtc(self.crtc);
            drmModeFreeEncoder(self.encoder);
            drmModeFreeConnector(self.connector);
        }
    }
}

struct Resource {
    id: u32,
    width: u32,
    height: u32,
    format: u32,
    hostmem: u64,
    scanout_bitmask: u32,
    transfer_rect: Rect,
    transfer_offset: u64,
    backing: Option<Vec<DmaSlice>>,
}

impl Resource {
    fn stride(&self) -> Result<usize, String> {
        if self.height == 0 {
            return Err("resource height is zero".into());
        }
        Ok((self.hostmem / self.height as u64) as usize)
    }

    fn copy_rows(&self, rect: Rect, transfer_offset: u64, dest: &mut [u8]) -> Result<(), String> {
        let backing = self
            .backing
            .as_ref()
            .ok_or_else(|| "resource has no backing".to_string())?;
        if rect.width == 0 || rect.height == 0 {
            return Ok(());
        }
        if !rect.fits(self.width, self.height) {
            return Err("transfer rectangle is outside resource".into());
        }
        let stride = self.stride()?;
        let row_bytes = rect.width as usize * 4;
        for row in 0..rect.height {
            let src_offset = transfer_offset
                .checked_add((row as u64) * (stride as u64))
                .ok_or_else(|| "source offset overflow".to_string())?;
            let dst_offset = (rect.y + row) as usize * stride + rect.x as usize * 4;
            if dst_offset + row_bytes > dest.len() {
                return Err("destination offset outside framebuffer".into());
            }
            if !copy_from_backing(
                backing,
                src_offset,
                &mut dest[dst_offset..dst_offset + row_bytes],
            ) {
                return Err("source data outside resource backing".into());
            }
        }
        Ok(())
    }
}

fn copy_from_backing(backing: &[DmaSlice], offset: u64, dest: &mut [u8]) -> bool {
    let mut offset = offset as usize;
    let mut done = 0usize;
    for slice in backing {
        if done == dest.len() {
            return true;
        }
        let len = slice.len();
        if offset >= len {
            offset -= len;
            continue;
        }
        let take = (len - offset).min(dest.len() - done);
        dest[done..done + take].copy_from_slice(&slice.as_slice()[offset..offset + take]);
        done += take;
        offset = 0;
    }
    done == dest.len()
}

fn calc_hostmem(width: u32, height: u32) -> u64 {
    let stride = ((width as u64 * 32 + 31) >> 5) * 4;
    height as u64 * stride
}

struct Scanout {
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    resource_id: u32,
}

struct GpuConfig {
    events_read: u32,
    events_clear: u32,
    num_scanouts: u32,
    num_capsets: u32,
}

pub struct VirtioGpu {
    drm: DrmDevice,
    scanout: Scanout,
    requested_width: u32,
    requested_height: u32,
    config: GpuConfig,
    resources: BTreeMap<u32, Resource>,
    hostmem: u64,
    queue0: Option<VirtQueue>,
    queue1: Option<VirtQueue>,
    handle: Option<Arc<dyn VirtioTransportHandle>>,
}

impl VirtioGpu {
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        let drm = DrmDevice::new()?;
        Ok(Self {
            drm,
            scanout: Scanout {
                width: 0,
                height: 0,
                x: 0,
                y: 0,
                resource_id: 0,
            },
            requested_width: width,
            requested_height: height,
            config: GpuConfig {
                events_read: 0,
                events_clear: 0,
                num_scanouts: GPU_MAX_SCANOUTS,
                num_capsets: 0,
            },
            resources: BTreeMap::new(),
            hostmem: 0,
            queue0: None,
            queue1: None,
            handle: None,
        })
    }

    fn get_display_info(&self) -> Vec<u8> {
        let mut response = vec![0u8; 24 + VIRTIO_GPU_MAX_SCANOUTS * 24];
        write_u32(&mut response, 0, VIRTIO_GPU_RESP_OK_DISPLAY_INFO);
        let offsets = [
            (24usize, 0u32),
            (28, 0),
            (32, self.requested_width),
            (36, self.requested_height),
            (40, 1),
            (44, 0),
        ];
        for (offset, value) in offsets {
            write_u32(&mut response, offset, value);
        }
        response
    }

    fn create_2d(&mut self, request: &[u8]) -> Result<Vec<u8>, u32> {
        let resource_id = read_u32(request, 24).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let format = read_u32(request, 28).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let width = read_u32(request, 32).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let height = read_u32(request, 36).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        if resource_id == 0
            || self.resources.contains_key(&resource_id)
            || width == 0
            || height == 0
        {
            return Err(VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID);
        }
        let hostmem = calc_hostmem(width, height);
        if self.hostmem.saturating_add(hostmem) >= VIRTIO_GPU_MAX_HOSTMEM {
            return Err(VIRTIO_GPU_RESP_ERR_OUT_OF_MEMORY);
        }
        self.resources.insert(
            resource_id,
            Resource {
                id: resource_id,
                width,
                height,
                format,
                hostmem,
                scanout_bitmask: 0,
                transfer_rect: Rect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 0,
                },
                transfer_offset: 0,
                backing: None,
            },
        );
        self.hostmem += hostmem;
        Ok(ok_nodata())
    }

    fn unref(&mut self, request: &[u8]) -> Result<Vec<u8>, u32> {
        let resource_id = read_u32(request, 24).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let Some(resource) = self.resources.remove(&resource_id) else {
            return Err(VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID);
        };
        self.hostmem -= resource.hostmem;
        if resource.scanout_bitmask & 1 != 0 || self.scanout.resource_id == resource_id {
            self.scanout.resource_id = 0;
            self.scanout.width = 0;
            self.scanout.height = 0;
            self.drm.destroy_framebuffer();
        }
        Ok(ok_nodata())
    }

    fn set_scanout(&mut self, request: &[u8]) -> Result<Vec<u8>, u32> {
        let rect = Rect::from_bytes(request, 24).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let scanout_id = read_u32(request, 40).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let resource_id = read_u32(request, 44).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        if scanout_id != 0 {
            return Err(VIRTIO_GPU_RESP_ERR_INVALID_SCANOUT_ID);
        }
        let Some(resource) = self.resources.get(&resource_id) else {
            return Err(VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID);
        };
        if resource.backing.is_none() {
            return Err(VIRTIO_GPU_RESP_ERR_UNSPEC);
        }
        if !rect.fits(resource.width, resource.height) {
            return Err(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER);
        }
        let old_id = self.scanout.resource_id;
        if old_id != 0 {
            if let Some(old) = self.resources.get_mut(&old_id) {
                old.scanout_bitmask &= !1;
            }
        }
        if let Some(resource) = self.resources.get_mut(&resource_id) {
            resource.scanout_bitmask |= 1;
        }
        self.scanout = Scanout {
            width: rect.width,
            height: rect.height,
            x: rect.x,
            y: rect.y,
            resource_id,
        };
        log_info(&format!(
            "virtio-gpu: set_scanout resource={} rect={}x{} at {},{}",
            resource_id, rect.width, rect.height, rect.x, rect.y
        ));
        Ok(ok_nodata())
    }

    fn flush(&mut self, request: &[u8]) -> Result<Vec<u8>, u32> {
        let rect = Rect::from_bytes(request, 24).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let resource_id = read_u32(request, 40).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let Some(resource) = self.resources.get(&resource_id) else {
            return Err(VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID);
        };
        if resource.backing.is_none() {
            return Err(VIRTIO_GPU_RESP_ERR_UNSPEC);
        }
        if !rect.fits(resource.width, resource.height) {
            return Err(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER);
        }
        if resource.scanout_bitmask & 1 == 0 {
            return Ok(ok_nodata());
        }
        let transfer_rect = resource.transfer_rect;
        let transfer_offset = resource.transfer_offset;
        let width = resource.width;
        let height = resource.height;
        self.drm
            .ensure_framebuffer(width, height)
            .map_err(|_| VIRTIO_GPU_RESP_ERR_UNSPEC)?;
        let resource = self.resources.get(&resource_id).unwrap();
        self.drm
            .copy_and_present(resource, transfer_rect, transfer_offset)
            .map_err(|e| {
                log_error(&format!("virtio-gpu flush: {e}"));
                VIRTIO_GPU_RESP_ERR_UNSPEC
            })?;
        Ok(ok_nodata())
    }

    fn transfer_to_host_2d(&mut self, request: &[u8]) -> Result<Vec<u8>, u32> {
        let rect = Rect::from_bytes(request, 24).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let offset = read_u64(request, 40).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let resource_id = read_u32(request, 48).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let Some(resource) = self.resources.get_mut(&resource_id) else {
            return Err(VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID);
        };
        if !rect.fits(resource.width, resource.height) {
            return Err(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER);
        }
        resource.transfer_rect = rect;
        resource.transfer_offset = offset;
        Ok(ok_nodata())
    }

    fn attach_backing(&mut self, request: &[u8]) -> Result<Vec<u8>, u32> {
        let resource_id = read_u32(request, 24).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let nr_entries = read_u32(request, 28).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        if nr_entries > 16384 {
            return Err(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER);
        }
        {
            let Some(resource) = self.resources.get(&resource_id) else {
                return Err(VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID);
            };
            if resource.backing.is_some() {
                return Err(VIRTIO_GPU_RESP_ERR_UNSPEC);
            }
        }
        let handle = self
            .handle
            .as_ref()
            .cloned()
            .ok_or(VIRTIO_GPU_RESP_ERR_UNSPEC)?;
        let mem = handle.guest_memory();
        let inst = handle.zone_instance();
        let dev_id = handle.device_instance_id();
        let mut backing = Vec::with_capacity(nr_entries as usize);
        for index in 0..nr_entries as usize {
            let offset = 32 + index * 16;
            let addr = read_u64(request, offset).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
            let len = read_u32(request, offset + 8).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
            if len == 0 {
                return Err(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER);
            }
            let slice = mem
                .acquire_dma(inst, dev_id, addr, len as usize, DmaAccess::Read)
                .map_err(|_| VIRTIO_GPU_RESP_ERR_UNSPEC)?;
            backing.push(slice);
        }
        let Some(resource) = self.resources.get_mut(&resource_id) else {
            return Err(VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID);
        };
        resource.backing = Some(backing);
        Ok(ok_nodata())
    }

    fn detach_backing(&mut self, request: &[u8]) -> Result<Vec<u8>, u32> {
        let resource_id = read_u32(request, 24).ok_or(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)?;
        let Some(resource) = self.resources.get_mut(&resource_id) else {
            return Err(VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID);
        };
        if resource.backing.is_none() {
            return Err(VIRTIO_GPU_RESP_ERR_UNSPEC);
        }
        resource.backing = None;
        Ok(ok_nodata())
    }

    fn handle_request(&mut self, request: &[u8], capacity: usize) -> Vec<u8> {
        if request.len() < 24 {
            return if capacity >= 24 {
                error_response(VIRTIO_GPU_RESP_ERR_UNSPEC)
            } else {
                Vec::new()
            };
        }
        let command = read_u32(request, 0).unwrap();
        let result = match command {
            VIRTIO_GPU_CMD_GET_DISPLAY_INFO => Ok(self.get_display_info()),
            VIRTIO_GPU_CMD_RESOURCE_CREATE_2D => self.create_2d(request),
            VIRTIO_GPU_CMD_RESOURCE_UNREF => self.unref(request),
            VIRTIO_GPU_CMD_SET_SCANOUT => self.set_scanout(request),
            VIRTIO_GPU_CMD_RESOURCE_FLUSH => self.flush(request),
            VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D => self.transfer_to_host_2d(request),
            VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING => self.attach_backing(request),
            VIRTIO_GPU_CMD_RESOURCE_DETACH_BACKING => self.detach_backing(request),
            VIRTIO_GPU_CMD_GET_EDID
            | VIRTIO_GPU_CMD_GET_CAPSET_INFO
            | VIRTIO_GPU_CMD_GET_CAPSET => Err(VIRTIO_GPU_RESP_ERR_UNSPEC),
            _ => Err(VIRTIO_GPU_RESP_ERR_UNSPEC),
        };
        let response = match result {
            Ok(response) => response,
            Err(code) => error_response(code),
        };
        if response.len() <= capacity {
            response
        } else if capacity >= 24 {
            error_response(VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER)
        } else {
            Vec::new()
        }
    }

    fn process_queue(&mut self, queue_index: u16) {
        let mut queue = if queue_index == GPU_CONTROL_QUEUE {
            self.queue0.take()
        } else {
            self.queue1.take()
        };
        let Some(mut queue) = queue.take() else {
            return;
        };
        let Some(handle) = self.handle.as_ref().cloned() else {
            if queue_index == GPU_CONTROL_QUEUE {
                self.queue0 = Some(queue);
            } else {
                self.queue1 = Some(queue);
            }
            return;
        };
        let mem = handle.guest_memory();
        let inst = handle.zone_instance();
        let dev_id = handle.device_instance_id();
        let mut processed = false;
        loop {
            let chain = match queue.pop_chain(mem, inst, dev_id) {
                Ok(Some(chain)) => chain,
                Ok(None) => break,
                Err(err) => {
                    log_error(&format!("virtio-gpu queue error: {err}"));
                    break;
                }
            };
            let mut request = Vec::new();
            for seg in &chain.readable {
                if let Ok(dma) =
                    mem.acquire_dma(inst, dev_id, seg.addr, seg.len as usize, DmaAccess::Read)
                {
                    request.extend_from_slice(dma.as_slice());
                }
            }
            let capacity = chain
                .writable
                .iter()
                .map(|seg| seg.len as usize)
                .sum::<usize>();
            let response = self.handle_request(&request, capacity);
            let mut written = 0usize;
            for seg in &chain.writable {
                if written == response.len() {
                    break;
                }
                if let Ok(mut dma) =
                    mem.acquire_dma(inst, dev_id, seg.addr, seg.len as usize, DmaAccess::Write)
                {
                    let take = (response.len() - written).min(dma.len());
                    dma.as_mut_slice()[..take].copy_from_slice(&response[written..written + take]);
                    written += take;
                }
            }
            match queue.push_used(mem, inst, dev_id, chain.head_index, written as u32) {
                Ok(_) => processed = true,
                Err(err) => {
                    log_error(&format!("virtio-gpu push_used failed: {err}"));
                    break;
                }
            }
        }
        if queue_index == GPU_CONTROL_QUEUE {
            self.queue0 = Some(queue);
        } else {
            self.queue1 = Some(queue);
        }
        if processed {
            handle.signal_used(queue_index);
        }
    }
}

impl VirtioDevice for VirtioGpu {
    fn device_id(&self) -> u32 {
        device_id::GPU
    }

    fn num_queues(&self) -> u16 {
        GPU_MAX_QUEUES
    }

    fn queue_max_size(&self, _queue_index: u16) -> u16 {
        GPU_QUEUE_MAX_SIZE
    }

    fn device_features(&self) -> FeatureSet {
        FeatureSet::EMPTY
            .with_bit(feature::VERSION_1)
            .with_bit(feature::RING_INDIRECT_DESC)
    }

    fn read_config(&self, offset: u64, data: &mut [u8]) {
        let values = [
            self.config.events_read,
            self.config.events_clear,
            self.config.num_scanouts,
            self.config.num_capsets,
        ];
        let mut bytes = [0u8; 16];
        for (i, value) in values.iter().enumerate() {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        let start = offset as usize;
        if start < bytes.len() {
            let take = data.len().min(bytes.len() - start);
            data[..take].copy_from_slice(&bytes[start..start + take]);
        }
    }

    fn write_config(&mut self, offset: u64, data: &[u8]) {
        if offset == 4 && data.len() >= 4 {
            let clear = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
            self.config.events_read &= !clear;
        }
    }

    fn activate(
        &mut self,
        handle: Arc<dyn VirtioTransportHandle>,
        queues: Vec<VirtQueue>,
    ) -> Result<(), VirtioError> {
        for queue in queues {
            match queue.index() {
                GPU_CONTROL_QUEUE => self.queue0 = Some(queue),
                GPU_CURSOR_QUEUE => self.queue1 = Some(queue),
                _ => return Err(VirtioError::InvalidQueue(queue.index())),
            }
        }
        if self.queue0.is_none() {
            return Err(VirtioError::DeviceState("GPU control queue missing"));
        }
        self.handle = Some(handle);
        Ok(())
    }

    fn notify_queue(&mut self, queue_index: u16, _data: NotifyData) -> Result<(), VirtioError> {
        if queue_index == GPU_CONTROL_QUEUE || queue_index == GPU_CURSOR_QUEUE {
            self.process_queue(queue_index);
            Ok(())
        } else {
            Err(VirtioError::InvalidQueue(queue_index))
        }
    }

    fn reset(&mut self) {
        self.queue0 = None;
        self.queue1 = None;
        self.handle = None;
        self.resources.clear();
        self.hostmem = 0;
        self.scanout = Scanout {
            width: 0,
            height: 0,
            x: 0,
            y: 0,
            resource_id: 0,
        };
        self.drm.destroy_framebuffer();
    }
}
