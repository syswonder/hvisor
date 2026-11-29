#!/bin/sh
set -eu

cd "$(dirname "$0")"
mountpoint -q /proc || mount -t proc proc /proc
mountpoint -q /sys || mount -t sysfs sysfs /sys
mkdir -p /dev/pts
mountpoint -q /dev/pts || mount -t devpts devpts /dev/pts
[ -d /sys/module/hvisor ] || insmod ./hvisor.ko

log=$(mktemp /tmp/hvisor-asterinas.XXXXXX)
nohup ./hvisor virtio start virtio-asterinas.json >"$log" 2>&1 </dev/null &
backend=$!
trap 'kill "$backend" 2>/dev/null || true' EXIT

console=
# hvisor-tool logs the PTY path to syslog and keeps the slave open.
for attempt in $(seq 1 100); do
    kill -0 "$backend" 2>/dev/null || break
    if [ -S /run/hvisor-virtio.sock ]; then
        for fd in /proc/"$backend"/fd/*; do
            path=$(readlink "$fd") || continue
            case "$path" in
                /dev/pts/[0-9]*) console=$path; break 2 ;;
            esac
        done
    fi
    sleep 0.1
done

if [ -z "$console" ]; then
    echo "Virtio console did not start. See hvisor-tool syslog and $log." >&2
    cat "$log" >&2
    exit 1
fi

./hvisor zone start zone1-asterinas.json
trap - EXIT
printf 'Asterinas console: %s\n' "$console"
