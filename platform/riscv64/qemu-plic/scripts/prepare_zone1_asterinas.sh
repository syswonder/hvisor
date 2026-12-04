#!/bin/sh
set -eu

if [ "$#" -ne 3 ]; then
    echo "Usage: $0 ASTERINAS_KERNEL_BIN INITRAMFS_CPIO_GZ OUTPUT_DIR" >&2
    exit 2
fi

kernel=$1
initramfs=$2
output=$3
platform=$(cd "$(dirname "$0")/.." && pwd)

# Keep these addresses in sync with zone1-asterinas.json and the DTS.
kernel_pa=$((0x85200000))
initrd_pa=$((0x8d000000))
initrd_gpa=$((0x88000000))
ram_end=$((0x8f000000))

if [ ! -s "$kernel" ] || [ ! -s "$initramfs" ]; then
    echo "The Asterinas kernel and initramfs must both be nonempty files." >&2
    exit 1
fi

kernel_size=$(stat -c %s -- "$kernel")
initrd_size=$(stat -c %s -- "$initramfs")
if [ "$kernel_size" -gt "$((initrd_pa - kernel_pa))" ] ||
   [ "$initrd_size" -gt "$((ram_end - initrd_pa))" ]; then
    echo "The kernel or initramfs exceeds its reserved range in Zone1 RAM." >&2
    exit 1
fi

staging=$(mktemp -d)
trap 'rm -rf -- "$staging"' EXIT
dtb=$staging/zone1-asterinas.dtb
dtc -I dts -O dtb -o "$dtb" "$platform/image/dts/zone1-asterinas.dts"
fdtput -t x "$dtb" /chosen linux,initrd-start 0 "$(printf '%x' "$initrd_gpa")"
fdtput -t x "$dtb" /chosen linux,initrd-end 0 "$(printf '%x' "$((initrd_gpa + initrd_size))")"
# od produces one hex byte per cell for fdtput's byte format.
set -- $(od -An -v -N32 -tx1 /dev/urandom)
fdtput -t bx "$dtb" /chosen rng-seed "$@"

mkdir -p -- "$output"
install -m 644 -- "$kernel" "$output/asterinas-riscv64.bin"
install -m 644 -- "$initramfs" "$output/initramfs.cpio.gz"
install -m 644 -- "$dtb" "$platform/configs/zone1-asterinas.json" \
    "$platform/configs/virtio-asterinas.json" "$output/"
install -m 755 -- "$platform/scripts/boot_zone1_asterinas.sh" "$output/"

if [ ! -e "$output/zone1_disk.img" ]; then
    mkfs.ext2 -q -b 4096 -F -O ^ext_attr,^resize_inode,^dir_index \
        "$staging/zone1_disk.img" 32M
    cp --sparse=always --update=none -- "$staging/zone1_disk.img" "$output/zone1_disk.img"
fi
