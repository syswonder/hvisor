#!/bin/bash
# SPDX-License-Identifier: MulanPSL-2.0

set -euo pipefail

if [[ $# -ne 6 || "$1" == "--help" ]]; then
    printf 'Usage: %s HVISOR_BIN ZONE0_IMAGE ZONE0_DTB ZONE0_ROOTFS HVISOR_TOOL HVISOR_KO\n' "$0"
    printf 'Use a Zone0 DTB with init=/bin/sh and an offline ext4 rootfs.\n'
    [[ "${1:-}" == "--help" ]]
    exit
fi

for input in "$@"; do
    if [[ ! -f "$input" ]]; then
        printf 'File not found: %s\n' "$input" >&2
        exit 1
    fi
done

test_dir=$(cd -- "$(dirname -- "$0")" && pwd)
cross="${CROSS_COMPILE:-riscv64-linux-gnu-}"
work_dir=$(mktemp -d)
qemu_pid=
cleanup() {
    if [[ -n "$qemu_pid" ]]; then
        kill "$qemu_pid" 2>/dev/null || true
        wait "$qemu_pid" 2>/dev/null || true
    fi
    rm -rf -- "$work_dir"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Load the test guest at GPA 0x80200000, mapped to HPA 0x85200000.
"${cross}gcc" -O2 -Wall -Wextra -Werror -ffreestanding \
    -nostdlib -static -fno-pie -no-pie -mcmodel=medany -mno-relax \
    -msmall-data-limit=0 -Wl,--build-id=none,-Ttext=0x80200000 \
    -o "$work_dir/guest.elf" "$test_dir/guest.c"
"${cross}objcopy" -O binary "$work_dir/guest.elf" "$work_dir/guest.bin"

cat >"$work_dir/zone.json" <<'JSON'
{
    "arch": "riscv",
    "name": "sbi-dbcn-test",
    "zone_id": 1,
    "cpus": [2],
    "memory_regions": [
        {
            "type": "ram",
            "physical_start": "0x85000000",
            "virtual_start": "0x80000000",
            "size": "0x0a000000"
        }
    ],
    "interrupts": [],
    "ivc_configs": [],
    "kernel_filepath": "./guest.bin",
    "dtb_filepath": "null",
    "kernel_load_paddr": "0x85200000",
    "dtb_load_paddr": "0x0",
    "entry_point": "0x80200000",
    "arch_config": {
        "plic_base": "0x0c000000",
        "plic_size": "0x04000000",
        "aplic_base": "0x0",
        "aplic_size": "0x0"
    },
    "pci_config": [],
    "alloc_pci_devs": []
}
JSON

rootfs="$work_dir/rootfs.ext4"
cp --sparse=always -- "$4" "$rootfs"
cp -- "$5" "$work_dir/hvisor"
cp -- "$6" "$work_dir/hvisor.ko"
e2fsck -p "$rootfs" || [[ $? -eq 1 ]]
(
    cd "$work_dir"
    debugfs -w -R 'mkdir /dbcn-test' rootfs.ext4
    for file in guest.bin zone.json hvisor hvisor.ko; do
        debugfs -w -R "write $file /dbcn-test/$file" rootfs.ext4
        debugfs -R "cat /dbcn-test/$file" rootfs.ext4 | cmp -- "$file" -
    done
)

serial="$work_dir/serial.log"
mkfifo "$work_dir/serial-input"
exec 3<>"$work_dir/serial-input"
qemu-system-riscv64 \
    -machine virt,aclint=on -cpu rva23s64,sv48=on,svadu=on,svade=off \
    -smp 4 -m 4G -bios default -kernel "$1" \
    -display none -serial stdio -monitor none \
    -device "loader,file=$2,addr=0x90000000,force-raw=on" \
    -device "loader,file=$3,addr=0x8f000000,force-raw=on" \
    -drive "if=none,file=$rootfs,id=root,format=raw" \
    -device virtio-blk-pci,drive=root,disable-legacy=on,addr=01.0 \
    <&3 3>&- >"$serial" 2>&1 &
qemu_pid=$!

wait_for() {
    local marker="$1"
    local deadline=$((SECONDS + 45))
    while (( SECONDS < deadline )) && kill -0 "$qemu_pid" 2>/dev/null; do
        if grep -qE 'FAIL |panic occurred' "$serial"; then
            break
        fi
        if grep -qE -- "$marker" "$serial"; then
            return 0
        fi
        sleep 0.1
    done
    printf 'Expected serial output: %s\n' "$marker" >&2
    tail -n 80 "$serial" >&2
    return 1
}

wait_for '^# '
printf '%s\n' "PS1='' && cd /dbcn-test && chmod +x ./hvisor && insmod ./hvisor.ko && ./hvisor zone start zone.json" >&3
wait_for 'DBCN regression passed'
if ! grep -qF 'cross-page bytes: ABCD' "$serial"; then
    printf 'DBCN output was truncated or out of order.\n' >&2
    tail -n 80 "$serial" >&2
    exit 1
fi
grep -E '^(PASS |cross-page bytes:|DBCN regression)' "$serial"
