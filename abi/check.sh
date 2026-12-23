#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT

./abi/generate-header.sh "$tmp"
if ! cmp -s abi/include/hvisor_abi.h "$tmp"; then
    echo "abi/include/hvisor_abi.h is out of date; run ./abi/generate-header.sh" >&2
    diff -u abi/include/hvisor_abi.h "$tmp" || true
    exit 1
fi

cargo test -p hvisor-abi
echo "ABI checks passed"
