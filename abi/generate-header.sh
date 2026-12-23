#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

out="${1:-abi/include/hvisor_abi.h}"
mkdir -p "$(dirname "$out")"
cbindgen --config abi/cbindgen.toml --crate hvisor-abi --output "$out"
