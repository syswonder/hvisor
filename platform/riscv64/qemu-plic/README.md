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

> **Recommended QEMU version**: `7.2.0` (tested and verified)

### Prerequisites

- A compiled Linux kernel
- Two root filesystems (`rootfs`)

### Generate Device Tree Blob (DTB)

Run the following command to generate the device tree file:

```bash
make BID=riscv64/qemu-plic dtb
```

### Prepare Root Filesystem

Copy the following files into the root filesystem of your primary Linux instance:

- configs/virtio-backend.json

- configs/zone1-linux-virtio.json

- zone1-linux.dtb

- Compiled hvisor binary

- hvisor.ko kernel module

- Scripts from the scripts/ directory (optional)

### Boot Instructions

Boot into the root Linux shell.

Execute the boot script:

```bash
./boot_linux.sh
```

After the system starts, connect to the non-root zone’s virtual serial console using:

```bash
screen /dev/xxx (Replace xxx with the actual number.)
```

### Notes
In the current configuration, the virtio-console backend runs inside root Linux, not in QEMU.
Both the root zone and zone1 are assigned one virtio-pci-blk device(using wired-interrupt) each.

### Asterinas Zone1

The QEMU PLIC platform uses `rva23s64,sv48=on,svadu=on,svade=off` for the
default Sv48 Asterinas build. QEMU 10.2.1 was used to verify these options.
The Asterinas guest uses SBI for early boot messages and virtio-console for the
interactive shell.

1. Build the RISC-V Asterinas guest kernel and initramfs in the Asterinas
   checkout with `make kernel TARGET_ARCH=riscv64`. Convert the resulting QEMU
   ELF to a raw image using `rust-objcopy -O binary`.
2. From the hvisor checkout, prepare the Zone1 files. The script uses the actual
   initramfs size when setting the device tree's initrd range.

   ```sh
   platform/riscv64/qemu-plic/scripts/prepare_zone1_asterinas.sh \
       /path/to/asterinas-riscv64.bin /path/to/initramfs.cpio.gz /path/to/zone1-files
   ```

3. Copy the prepared directory into the Linux Zone0 root filesystem with the
   RISC-V `hvisor` and `hvisor.ko` built from `hvisor-tool/`. Boot the QEMU PLIC
   platform with Linux as Zone0. If using `make BID=riscv64/qemu-plic run`,
   resume the paused VM with `cont` in the QEMU monitor.
4. Once in Linux Zone0, run `./boot_zone1_asterinas.sh` from the prepared
   directory. Open the reported `/dev/pts/N` with `screen` and run
   `uname -m` in the Asterinas shell. It should print `riscv64`. Type the
   command interactively since pasting may drop bytes on the console.

### IOMMU (draft)

Please confirm qemu-system-riscv64 version >= 10.0.0, add iommu-sys=on for machine param and iommu_platform=on for devices linked behind iommu. (refer to platform.mk)

Enable IOMMU in **`kconfig/defconfig`** (`CONFIG_IOMMU`, `CONFIG_RISCV_IOMMU`, `CONFIG_SHARE_S2PT`, etc.) for hvisor.

