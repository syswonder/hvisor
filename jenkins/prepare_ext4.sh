#!/bin/sh

set -eu

workspace=${WORKSPACE_ROOT:-$(pwd)}
arch=${ARCH:?ARCH is required}
board=${BOARD:?BOARD is required}
kdir=${KDIR:?KDIR is required}
tool=${HVISOR_TOOL_PATH:-hvisor-tool}
case "$tool" in
    /*) ;;
    *) tool="$workspace/$tool" ;;
esac

case "$arch" in
    aarch64) kernel_arch=arm64 ;;
    riscv64) kernel_arch=riscv ;;
    *) echo "Unsupported architecture for debugfs image preparation: $arch" >&2; exit 1 ;;
esac

platform="$workspace/platform/$arch/$board"
disk_dir="$platform/image/virtdisk"
root_disk="$disk_dir/rootfs1.ext4"
zone_disk="$disk_dir/rootfs2.ext4"
test -s "$root_disk" || { echo "Missing QEMU root disk: $root_disk" >&2; exit 1; }
debugfs=$(command -v debugfs || printf '%s\n' /usr/sbin/debugfs)
test -x "$debugfs" || { echo 'QEMU image preparation requires e2fsprogs (debugfs)' >&2; exit 1; }

staging=$(mktemp -d "$disk_dir/.ci-rootfs.XXXXXX")
trap 'rm -rf "$staging"' EXIT
cd "$staging"
mkdir payload readback
cp "$tool/output/hvisor" "$tool/output/hvisor.ko" \
    "$kdir/arch/$kernel_arch/boot/Image" "$platform/image/dts/zone1-linux.dtb" \
    "$platform/configs/zone1-linux.json" "$platform/configs/zone1-linux-virtio.json" \
    "$platform/scripts/boot_zone1.sh" "$workspace/jenkins/check_serial.sh" payload/
chmod 755 payload/hvisor payload/boot_zone1.sh

# Work on a sparse copy. debugfs can return success even if an individual
# write fails, so read back the files before replacing the workspace image.
cp --sparse=always --reflink=auto "$root_disk" rootfs1.ext4
chmod u+w rootfs1.ext4
for file in payload/*; do
    name=${file##*/}
    printf 'rm /root/%s\nwrite %s /root/%s\n' "$name" "$file" "$name" >> writes
    printf 'set_inode_field /root/%s uid 0\nset_inode_field /root/%s gid 0\n' "$name" "$name" >> writes
    printf 'dump /root/%s readback/%s\n' "$name" "$name" >> reads
done
"$debugfs" -w -f writes rootfs1.ext4
"$debugfs" -f reads rootfs1.ext4
for file in payload/*; do
    cmp "$file" "readback/${file##*/}"
done

# The dual-disk platform attaches a separate image when its Virtio config
# uses /dev/vdb. Older CI images may still store that image under /root.
if grep -Eq '"img"[[:space:]]*:[[:space:]]*"/dev/vdb"' payload/zone1-linux-virtio.json &&
    [ ! -s "$zone_disk" ]; then
    "$debugfs" -R 'dump /root/rootfs2.ext4 rootfs2.ext4' rootfs1.ext4
    test -s rootfs2.ext4 || { echo "Missing QEMU Zone 1 disk: $zone_disk" >&2; exit 1; }
    mv rootfs2.ext4 "$zone_disk"
fi
mv rootfs1.ext4 "$root_disk"
