# imx8mp-1g — Forlinx OKMX8MPQ-C with the 1 GiB core board

Variant of `imx8mp` for the 1 GiB core board `FETMX8MPQ-C+161GOE16M8GIB10`
(1 GiB LPDDR4, 8 GB eMMC). `imx8mp` uses memory up to 0xd0000000 and does not
work on this board.

## Boot firmware

The 1 GiB image (`imx-boot_1G.bin` in the Forlinx SDK) is recommended. The
factory eMMC contains it. To boot from eMMC, set the carrier switch S1 to
MODE3..MODE0 = OFF, OFF, ON, OFF (SD boot is OFF, OFF, ON, ON).

The 4 GiB image (`imx-boot_4G.bin`, which the hvisor manual writes to the SD
card) also works with this layout, but reports 4 GiB. The 1 GiB windows at
0x40000000, 0x80000000, 0xc0000000 and 0x100000000 are the same memory, so
loading anything above 0x80000000 silently overwrites low memory.

## Memory layout

| Range | Size | Use |
|---|---|---|
| 0x40000000 – 0x40400000 | 4 MiB | board DTB (U-Boot `bootm` fdt argument) |
| 0x40400000 – 0x48000000 | 124 MiB | hvisor (uses about 68 MiB) |
| 0x48000000 – 0x54000000 | 192 MiB | zone1 RAM (DTB 0x48000000, kernel 0x48400000) |
| 0x54000000 – 0x58000000 | 64 MiB | not used: M7 rpmsg buffers and TEE |
| 0x58000000 – 0x80000000 | 640 MiB | zone0 RAM (DTB 0x58000000, kernel 0x58400000) |

The root zone also maps zone1's RAM (reserved `no-map` in `zone0.dts`) for the
virtio backend.

Load and boot from U-Boot:

```
tftp 0x40000000 OK8MP-C.dtb
tftp 0x40400000 hvisor.bin
tftp 0x58000000 zone0.dtb
tftp 0x58400000 Image
bootm 0x40400000 - 0x40000000
```

## Zones

- zone0: CPUs 0–1, root filesystem on the SD card (`/dev/mmcblk2p1`).
- zone1: CPUs 2–3, virtio-blk root filesystem (`rootfs.ext4`), console on UART4
  (`ttymxc3`, the second port of the on-board CH342). Two configs:
  - `zone1-linux`: no PCI devices.
  - `zone1-linux-pci`: also assigns PCIe device 01:00.1, which zone1 sees as
    01:00.0. The zone1 kernel needs `CONFIG_PCIE_DW_PLAT_HOST=y`, which
    `OK8MP-C_defconfig` does not set.

Restart the virtio backend before every zone1 start. Otherwise zone1 stops at
`Waiting for root device /dev/vda`.

## Known issues

- PCIe devices in zone0 are ignored (`unknown header type 7f`) until hvisor
  programs the ATU on every DWC config access.
- With PCIe enabled in `zone0.dts`, the Forlinx 5.4.70 kernel usually loses the
  SD card at boot. Apply Linux commit 9af372dc70e9 to the kernel. Boot then
  takes about 20 s longer, with two `mmc2: Timeout` messages.
- Starting zone1 disables the DWC MSI SPI (172), so PCIe devices in zone0 stop
  receiving interrupts. `zone1-linux-pci` needs hvisor to manage this shared SPI.
- Programs on the SD card root filesystem sometimes crash, which can panic
  zone0 at boot. This also happens without hvisor; the cause is unknown.
