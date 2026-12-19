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

//! Linux ioctl encodings, `/dev/hvisor` device wrappers, PTY, TAP, and syslog FFI.

use core::mem::size_of;
#[cfg(target_os = "linux")]
use hvisor_abi::HvVirtioBridge;
use hvisor_abi::{
    HvIrqLineArgs, HvLoadImageArgs, HvScmiClockArgs, HvScmiPowerArgs, HvScmiResetArgs,
    HvZoneBootMode, HvZoneListArgs,
};

#[allow(dead_code)]
pub const HVISOR_DEVICE: &str = "/dev/hvisor";
#[allow(dead_code)]
pub const VIRTIO_CTRL_SOCKET_PATH: &str = "/run/hvisor-virtio.sock";
#[allow(dead_code)]
pub const MMAP_SIZE: usize = 4096;

const IOC_NONE: u32 = 0;
const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

pub const fn ioc(dir: u32, ty: u32, nr: u32, size: usize) -> u64 {
    (((dir & 0x3) << 30) | (((size as u32) & 0x3fff) << 16) | ((ty & 0xff) << 8) | (nr & 0xff))
        as u64
}

pub const HVISOR_INIT_VIRTIO: u64 = ioc(IOC_NONE, 1, 0, 0);
pub const HVISOR_FINISH_REQ: u64 = ioc(IOC_NONE, 1, 2, 0);
pub const HVISOR_ZONE_START: u64 = ioc(IOC_WRITE, 1, 3, size_of::<*const u8>());
pub const HVISOR_ZONE_SHUTDOWN: u64 = ioc(IOC_WRITE, 1, 4, size_of::<u64>());
pub const HVISOR_ZONE_LIST: u64 = ioc(IOC_READ, 1, 5, size_of::<*const HvZoneListArgs>());
pub const HVISOR_CONFIG_CHECK: u64 = ioc(IOC_READ, 1, 6, size_of::<*const u64>());
pub const HVISOR_SET_EVENTFD: u64 = ioc(IOC_WRITE, 1, 7, size_of::<i32>());
pub const HVISOR_LOAD_IMAGE: u64 = ioc(IOC_WRITE, 1, 8, size_of::<HvLoadImageArgs>());
#[allow(dead_code)]
pub const HVISOR_SET_BOOT_MODE: u64 = ioc(IOC_WRITE, 1, 9, size_of::<*const HvZoneBootMode>());
pub const HVISOR_DEASSERT_IRQ: u64 = ioc(IOC_WRITE, 1, 11, size_of::<HvIrqLineArgs>());
pub const HVISOR_SCMI_CLOCK_IOCTL: u64 =
    ioc(IOC_READ | IOC_WRITE, 1, 32, size_of::<HvScmiClockArgs>());
pub const HVISOR_SCMI_RESET_IOCTL: u64 =
    ioc(IOC_READ | IOC_WRITE, 1, 33, size_of::<HvScmiResetArgs>());
pub const HVISOR_SCMI_POWER_IOCTL: u64 =
    ioc(IOC_READ | IOC_WRITE, 1, 34, size_of::<HvScmiPowerArgs>());

#[allow(dead_code)]
pub const BLKGETSIZE64: u64 = ioc(IOC_READ, 0x12, 114, size_of::<usize>());
#[allow(dead_code)]
pub const TUNSETIFF: u64 = ioc(IOC_WRITE, b'T' as u32, 202, size_of::<i32>());

#[cfg(target_os = "linux")]
pub mod linux {
    use super::*;
    use core::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CStr};
    use std::ffi::CString;
    use std::fs::OpenOptions;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};

    pub const PROT_READ: c_int = 1;
    pub const PROT_WRITE: c_int = 2;
    pub const MAP_SHARED: c_int = 1;
    pub const O_RDWR: c_int = 2;
    pub const O_NOCTTY: c_int = 0x100;
    pub const O_NONBLOCK: c_int = 0x800;
    pub const EFD_NONBLOCK: c_int = 0x800;
    pub const EFD_CLOEXEC: c_int = 0x80000;
    pub const POLLIN: i16 = 0x0001;
    pub const IFF_TAP: u16 = 0x0002;
    pub const IFF_NO_PI: u16 = 0x1000;
    pub const LOG_PID: c_int = 0x01;
    pub const LOG_NDELAY: c_int = 0x08;
    pub const LOG_DAEMON: c_int = 3 << 3;
    pub const LOG_INFO: c_int = 6;
    pub const LOG_ERR: c_int = 3;
    pub const F_GETFL: c_int = 3;
    pub const F_SETFL: c_int = 4;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct PollFd {
        pub fd: c_int,
        pub events: i16,
        pub revents: i16,
    }

    // Oversized buffer covering struct termios across all 64-bit Linux musl arches.
    #[repr(C)]
    pub struct Termios {
        pub _raw: [u8; 128],
    }

    #[repr(C)]
    pub struct IfReq {
        pub ifr_name: [c_char; 16],
        pub ifr_flags: u16,
        pub _pad: [u8; 22],
    }

    extern "C" {
        pub fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        pub fn mmap(
            addr: *mut c_void,
            length: usize,
            prot: c_int,
            flags: c_int,
            fd: c_int,
            offset: i64,
        ) -> *mut c_void;
        pub fn munmap(addr: *mut c_void, length: usize) -> c_int;
        pub fn eventfd(initval: c_uint, flags: c_int) -> c_int;
        pub fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
        pub fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
        pub fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        pub fn pread(fd: c_int, buf: *mut c_void, count: usize, offset: i64) -> isize;
        pub fn pwrite(fd: c_int, buf: *const c_void, count: usize, offset: i64) -> isize;
        pub fn fsync(fd: c_int) -> c_int;
        pub fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;

        pub fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
        pub fn posix_openpt(flags: c_int) -> c_int;
        pub fn grantpt(fd: c_int) -> c_int;
        pub fn unlockpt(fd: c_int) -> c_int;
        pub fn ptsname(fd: c_int) -> *const c_char;
        pub fn tcgetattr(fd: c_int, termios_p: *mut Termios) -> c_int;
        pub fn cfmakeraw(termios_p: *mut Termios);
        pub fn tcsetattr(fd: c_int, optional_actions: c_int, termios_p: *const Termios) -> c_int;
        pub fn openlog(ident: *const c_char, option: c_int, facility: c_int);
        pub fn syslog(priority: c_int, fmt: *const c_char, ...);
    }

    pub fn init_syslog() {
        static IDENT: &[u8] = b"hvisor-tool\0";
        unsafe {
            openlog(
                IDENT.as_ptr() as *const c_char,
                LOG_PID | LOG_NDELAY,
                LOG_DAEMON,
            );
        }
    }

    pub fn log_info(msg: &str) {
        if let Ok(cmsg) = CString::new(msg) {
            static FMT: &[u8] = b"%s\0";
            unsafe { syslog(LOG_INFO, FMT.as_ptr() as *const c_char, cmsg.as_ptr()) };
        }
    }

    pub fn log_error(msg: &str) {
        eprintln!("[hvisor-rs] ERROR: {msg}");
        if let Ok(cmsg) = CString::new(msg) {
            static FMT: &[u8] = b"%s\0";
            unsafe { syslog(LOG_ERR, FMT.as_ptr() as *const c_char, cmsg.as_ptr()) };
        }
    }

    pub fn set_nonblocking(fd: RawFd) -> io::Result<()> {
        let flags = unsafe { fcntl(fd, F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { fcntl(fd, F_SETFL, flags | O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Thin handle to `/dev/hvisor`.
    pub struct HvisorDev {
        fd: OwnedFd,
    }

    impl HvisorDev {
        pub fn open() -> io::Result<Self> {
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .open(HVISOR_DEVICE)?;
            Ok(Self { fd: f.into() })
        }

        pub fn raw_fd(&self) -> RawFd {
            self.fd.as_raw_fd()
        }

        #[cfg(test)]
        pub fn from_fd(fd: OwnedFd) -> Self {
            Self { fd }
        }

        pub fn config_check(&self) -> io::Result<u64> {
            let mut ver: u64 = 0;
            let ret = unsafe {
                ioctl(
                    self.raw_fd(),
                    HVISOR_CONFIG_CHECK as c_ulong,
                    &mut ver as *mut u64,
                )
            };
            if ret < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(ver)
        }

        pub fn load_image(&self, buf: &[u8], load_paddr: u64) -> io::Result<()> {
            let args = HvLoadImageArgs {
                user_buffer: buf.as_ptr() as u64,
                size: buf.len() as u64,
                load_paddr,
            };
            let ret = unsafe { ioctl(self.raw_fd(), HVISOR_LOAD_IMAGE as c_ulong, &args) };
            if ret < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub fn zone_start<T>(&self, cfg: &T) -> io::Result<()> {
            let ret =
                unsafe { ioctl(self.raw_fd(), HVISOR_ZONE_START as c_ulong, cfg as *const T) };
            if ret < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub fn zone_shutdown(&self, zone_id: u64) -> io::Result<()> {
            let ret = unsafe {
                ioctl(
                    self.raw_fd(),
                    HVISOR_ZONE_SHUTDOWN as c_ulong,
                    zone_id as c_ulong,
                )
            };
            if ret < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub fn zone_list(&self, zones: &mut [hvisor_abi::ZoneInfo]) -> io::Result<usize> {
            let args = HvZoneListArgs {
                cnt: zones.len() as u64,
                zones: zones.as_mut_ptr(),
            };
            let ret = unsafe { ioctl(self.raw_fd(), HVISOR_ZONE_LIST as c_ulong, &args) };
            if ret < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(ret as usize)
        }

        pub fn scmi_clock(&self, subcmd: u32, args: &mut HvScmiClockArgs) -> io::Result<()> {
            args.subcmd = subcmd;
            args.data_len = (size_of::<HvScmiClockArgs>() - 8) as u32;
            let ret = unsafe {
                ioctl(
                    self.raw_fd(),
                    HVISOR_SCMI_CLOCK_IOCTL as c_ulong,
                    args as *mut HvScmiClockArgs,
                )
            };
            if ret < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub fn scmi_reset(&self, subcmd: u32, args: &mut HvScmiResetArgs) -> io::Result<()> {
            args.subcmd = subcmd;
            args.data_len = (size_of::<HvScmiResetArgs>() - 8) as u32;
            let ret = unsafe {
                ioctl(
                    self.raw_fd(),
                    HVISOR_SCMI_RESET_IOCTL as c_ulong,
                    args as *mut HvScmiResetArgs,
                )
            };
            if ret < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub fn scmi_power(&self, subcmd: u32, args: &mut HvScmiPowerArgs) -> io::Result<()> {
            args.subcmd = subcmd;
            args.data_len = (size_of::<HvScmiPowerArgs>() - 8) as u32;
            let ret = unsafe {
                ioctl(
                    self.raw_fd(),
                    HVISOR_SCMI_POWER_IOCTL as c_ulong,
                    args as *mut HvScmiPowerArgs,
                )
            };
            if ret < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub fn init_virtio(&self) -> io::Result<(OwnedFd, *mut HvVirtioBridge)> {
            if unsafe { ioctl(self.raw_fd(), HVISOR_INIT_VIRTIO as c_ulong) } < 0 {
                return Err(io::Error::last_os_error());
            }
            let efd_raw = unsafe { eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC) };
            if efd_raw < 0 {
                return Err(io::Error::last_os_error());
            }
            let efd = unsafe { OwnedFd::from_raw_fd(efd_raw) };
            if unsafe {
                ioctl(
                    self.raw_fd(),
                    HVISOR_SET_EVENTFD as c_ulong,
                    efd.as_raw_fd() as c_long,
                )
            } < 0
            {
                return Err(io::Error::last_os_error());
            }
            let ptr = unsafe {
                mmap(
                    core::ptr::null_mut(),
                    MMAP_SIZE,
                    PROT_READ | PROT_WRITE,
                    MAP_SHARED,
                    self.raw_fd(),
                    0,
                )
            };
            if ptr as isize == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok((efd, ptr as *mut HvVirtioBridge))
        }

        pub fn finish_req(&self) -> io::Result<()> {
            if unsafe { ioctl(self.raw_fd(), HVISOR_FINISH_REQ as c_ulong) } < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        #[allow(dead_code)]
        pub fn deassert_irq(&self, zone_id: u32, irq_id: u32) -> io::Result<()> {
            let args = HvIrqLineArgs { zone_id, irq_id };
            if unsafe { ioctl(self.raw_fd(), HVISOR_DEASSERT_IRQ as c_ulong, &args) } < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub fn mmap_guest(&self, zone0_ipa: u64, size: usize) -> io::Result<*mut u8> {
            let ptr = unsafe {
                mmap(
                    core::ptr::null_mut(),
                    size,
                    PROT_READ | PROT_WRITE,
                    MAP_SHARED,
                    self.raw_fd(),
                    zone0_ipa as i64,
                )
            };
            if ptr as isize == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(ptr as *mut u8)
        }
    }

    pub fn open_pty() -> io::Result<(OwnedFd, OwnedFd, String)> {
        let master_raw = unsafe { posix_openpt(O_RDWR | O_NOCTTY) };
        if master_raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let master = unsafe { OwnedFd::from_raw_fd(master_raw) };
        if unsafe { grantpt(master.as_raw_fd()) } < 0 || unsafe { unlockpt(master.as_raw_fd()) } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let name_ptr = unsafe { ptsname(master.as_raw_fd()) };
        if name_ptr.is_null() {
            return Err(io::Error::last_os_error());
        }
        let name = unsafe { CStr::from_ptr(name_ptr) }
            .to_string_lossy()
            .into_owned();
        set_nonblocking(master.as_raw_fd())?;
        let c_name = CString::new(name.as_str()).map_err(|_| io::Error::from_raw_os_error(22))?;
        let slave_raw = unsafe { open(c_name.as_ptr(), O_RDWR | O_NOCTTY) };
        if slave_raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let slave = unsafe { OwnedFd::from_raw_fd(slave_raw) };
        let mut tio = Termios { _raw: [0; 128] };
        unsafe {
            if tcgetattr(slave.as_raw_fd(), &mut tio) == 0 {
                cfmakeraw(&mut tio);
                let _ = tcsetattr(slave.as_raw_fd(), 0, &tio);
            }
        }
        Ok((master, slave, name))
    }

    pub fn open_tap(tap_name: &str) -> io::Result<OwnedFd> {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/net/tun")?;
        let fd = f.into_raw_fd();
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut ifr = IfReq {
            ifr_name: [0; 16],
            ifr_flags: IFF_TAP | IFF_NO_PI,
            _pad: [0; 22],
        };
        for (i, b) in tap_name.bytes().take(15).enumerate() {
            ifr.ifr_name[i] = b as c_char;
        }
        if unsafe { ioctl(owned.as_raw_fd(), TUNSETIFF as c_ulong, &mut ifr) } < 0 {
            return Err(io::Error::last_os_error());
        }
        set_nonblocking(owned.as_raw_fd())?;
        Ok(owned)
    }

    pub fn block_device_size(fd: RawFd) -> io::Result<u64> {
        let mut bytes: u64 = 0;
        if unsafe { ioctl(fd, BLKGETSIZE64 as c_ulong, &mut bytes) } == 0 && bytes > 0 {
            return Ok(bytes);
        }
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        let meta = file.metadata();
        let _ = file.into_raw_fd();
        Ok(meta?.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers_match_linux_macros() {
        assert_eq!(HVISOR_INIT_VIRTIO, 0x0000_0100);
        assert_eq!(HVISOR_FINISH_REQ, 0x0000_0102);
        assert_eq!(HVISOR_ZONE_START, 0x4008_0103);
        assert_eq!(HVISOR_ZONE_SHUTDOWN, 0x4008_0104);
        assert_eq!(HVISOR_ZONE_LIST, 0x8008_0105);
        assert_eq!(HVISOR_CONFIG_CHECK, 0x8008_0106);
        assert_eq!(HVISOR_SET_EVENTFD, 0x4004_0107);
        assert_eq!(HVISOR_LOAD_IMAGE, 0x4018_0108);
        assert_eq!(HVISOR_DEASSERT_IRQ, 0x4008_010b);
        assert_eq!(HVISOR_SCMI_CLOCK_IOCTL, 0xc060_0120);
        assert_eq!(HVISOR_SCMI_RESET_IOCTL, 0xc014_0121);
        assert_eq!(HVISOR_SCMI_POWER_IOCTL, 0xc054_0122);
    }
}
