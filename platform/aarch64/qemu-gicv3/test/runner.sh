#!/bin/bash

set -e

PWD=$(pwd)
THIS=$(basename $0)
CARGO_BUILD_INPUT_ARG0=$1

ARCH=${ARCH}
BOARD=${BOARD}

HVISOR_ELF=$CARGO_BUILD_INPUT_ARG0

info() {
    echo "[INFO | $THIS] $1"
}

info "Running cargo test with env: ARCH=$ARCH, BOARD=$BOARD"

info "Building hvisor with $CARGO_BUILD_INPUT_ARG0"
info "PWD=$PWD, running cargo test"

if [ "$ARCH" == "aarch64" ]; then
    AARCH64_GIC_TEST_VERSION=3
    info "Using GIC version: $AARCH64_GIC_TEST_VERSION"
    info "Running QEMU with $HVISOR_ELF"

    qemu-system-aarch64 \
        -machine virt,gic-version=${AARCH64_GIC_TEST_VERSION},virtualization=on,iommu=smmuv3 \
        -cpu cortex-a57 -smp 4 -m 3G -nographic \
        -semihosting \
        -kernel $HVISOR_ELF \
        -global arm-smmuv3.stage=2

    exit 0
elif [ "$ARCH" == "riscv64" ]; then
    info "riscv64 auto test is not supported yet"
    exit 1
else
    info "Unsupported ARCH: $ARCH"
    exit 1
fi
