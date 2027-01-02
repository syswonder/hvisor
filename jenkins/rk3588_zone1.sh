#!/bin/sh
# Run in the verified tmpfs directory. Keep the UART for the console relay.
set -eu
test -f /proc/device-tree/reserved-memory/nonroot@40000000/no-map
test ! -e /dev/hvisor
insmod ./hvisor.ko
test -c /dev/hvisor
./hvisor virtio start zone1-linux-virtio.json </dev/null >virtio.log 2>&1 &
backend=$!
for attempt in $(seq 1 10); do
    if ! kill -0 "$backend" 2>/dev/null; then
        cat virtio.log
        exit 1
    fi
    if test -S /run/hvisor-virtio.sock; then
        exec ./hvisor zone start zone1-linux.json
    fi
    sleep 1
done
cat virtio.log
exit 1
