# Platform Configuration for RISC-V QEMU

This document describes the platform setup for running **hvisor** on the RISC-V QEMU virtual machine.

## Configuration Files Overview

- **`platform.mk`**:  
  Defines QEMU parameters for the current platform, including:
  - Number of harts (CPU cores)
  - Memory size
  - Virtio peripherals
  - PCI devices

- **`board.rs`**:  
  Contains board-specific configuration for **hvisor**, including:
  - Root zone settings
  - General platform initialization parameters

## Environment Setup

> **Recommended QEMU version**: `11.1.4` (tested and verified)

### Prepare the images

Place the Linux Zone0 kernel and disk images under
`platform/riscv64/qemu-plic/image/`. `rootfs2.ext4` is optional for
Asterinas; when it exists, the default QEMU command attaches it as the
second disk. Linux Zone1 uses it as `/dev/vdb`.

```text
image/
├── kernel/Image
└── virtdisk/
    ├── rootfs1.ext4
    └── rootfs2.ext4
```

Build the device trees and prepare the files for **one** of the guests below.

```sh
make BID=riscv64/qemu-plic dtb
```

Copy the RISC-V `hvisor` and `hvisor.ko` from `hvisor-tool/` into the same
directory as the chosen boot script in the Zone0 rootfs (`rootfs1.ext4`).
Build the module against the Zone0 kernel.

#### Linux

Enable `CONFIG_TUN=y` in the Zone0 kernel for the TAP backend.

Copy the following files into `/linux/` in the Zone0 rootfs, keeping them
all in one directory. Paths below are relative to `platform/riscv64/qemu-plic/`.

- The Zone1 kernel `Image`
- `image/dts/zone1-linux.dtb`
- `configs/virtio-backend.json` and `configs/zone1-linux.json`
- `scripts/boot_zone1.sh`

Keep `rootfs2.ext4` in `image/virtdisk/` on the host; it does not need to be
copied into the Zone0 rootfs.

#### Asterinas

Enable `CONFIG_TUN=y` in the Zone0 kernel for the TAP backend. Prepare the
raw RISC-V kernel and initramfs with the script below. If you have an ELF
kernel, convert it first with `llvm-objcopy -O binary kernel.elf asterinas.bin`.

```sh
platform/riscv64/qemu-plic/scripts/prepare_zone1_asterinas.sh \
    /path/to/asterinas.bin /path/to/initramfs.cpio.gz ./asterinas
```

Copy the resulting directory to `/asterinas` in the Zone0 rootfs. Rerun the
script and copy the updated files whenever the initramfs changes so the DTB
records its actual size.

## Boot Instructions

### Boot hvisor and Linux Zone0

```sh
make BID=riscv64/qemu-plic run
```

QEMU starts paused. Press `Ctrl+A`, then `C` to open the QEMU monitor, enter
`cont`, and switch back with the same key sequence. In the Zone0 root shell,
run the commands for your chosen guest.

### Linux Zone1

```sh
cd /linux
bash boot_zone1.sh
```

### Asterinas Zone1

```sh
cd /asterinas
./boot_zone1_asterinas.sh
```

### Verify Zone1 and connect to its console

Run `./hvisor zone list` in the same directory and check that Zone1 is
`running`. The Asterinas script prints the console path. For Linux, look for
`char device redirected to` in the Zone0 system log. If syslog is unavailable,
check `/dev/pts/` for the new terminal after starting the backend.

In Zone0, run `screen /dev/pts/N` using the reported path. In the guest
shell, `uname -m` should print `riscv64`.

## IOMMU (draft)

Please confirm qemu-system-riscv64 version >= 10.0.0, add iommu-sys=on for machine param and iommu_platform=on for devices linked behind iommu. (refer to platform.mk)

Enable IOMMU in **`kconfig/defconfig`** (`CONFIG_IOMMU`, `CONFIG_RISCV_IOMMU`, `CONFIG_SHARE_S2PT`, etc.) for hvisor.
