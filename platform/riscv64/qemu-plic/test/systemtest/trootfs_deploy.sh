#!/bin/bash
set -e
set -x            # Print commands for debugging

# ========================
# Environment Configuration
# ========================
WORKSPACE_ROOT="${GITHUB_WORKSPACE:-$(pwd)}"
ROOTFS_DIR="${WORKSPACE_ROOT}/platform/riscv64/qemu-plic/image/virtdisk/rootfs"
LINUX_KERNEL_DIR="${WORKSPACE_ROOT}/platform/riscv64/qemu-plic/image/virtdisk/linux_v6.10-rc1"
HVISOR_TOOL_DIR="${WORKSPACE_ROOT}/hvisor-tool"
CONFIG_DIR="${WORKSPACE_ROOT}/platform/riscv64/qemu-plic/configs"
TEST_DIR="${WORKSPACE_ROOT}/platform/riscv64/qemu-plic/test/systemtest"
DTS_DIR="${WORKSPACE_ROOT}/platform/riscv64/qemu-plic/image/dts"

# ========================
# Function Definitions
# ========================

mount_rootfs() {
    echo "=== Mounting root filesystem ==="
    sudo mkdir -p "${ROOTFS_DIR}"
    if ! sudo mount rootfs1.ext4 "${ROOTFS_DIR}"; then
        echo "ERROR: Failed to mount rootfs" >&2
        exit 1
    fi
}

prepare_sources() {
    echo "=== Preparing sources ==="
    git clone https://github.com/CHonghaohao/linux_v6.10-rc1.git || return 1
    if [ ! -f "${HVISOR_TOOL_DIR}/common/third_party/cJSON/cJSON.c" ]; then
        git -C "${WORKSPACE_ROOT}" submodule update --init --recursive hvisor-tool/common/third_party/cJSON || return 1
    fi
}

build_hvisor_tool() {
    echo "=== Building hvisor components ==="
    cd "${HVISOR_TOOL_DIR}"

    # Cross-compilation parameters
    make all \
        ARCH=riscv \
        LOG=LOG_INFO \
        KDIR="${LINUX_KERNEL_DIR}"
}

deploy_artifacts() {
    echo "=== Deploying build artifacts ==="
    local dest_dir="${ROOTFS_DIR}/home/riscv64"
    local test_dest="${dest_dir}/test"
    # Copy main components
    sudo cp -v "${HVISOR_TOOL_DIR}/linux/tool/hvisor" "${dest_dir}/"
    sudo cp -v "${HVISOR_TOOL_DIR}/linux/driver/hvisor.ko" "${dest_dir}/"
    # Device Tree & Configurations
    sudo cp -v "${DTS_DIR}/zone1-linux.dtb" "${dest_dir}/zone1-linux.dtb"
    sudo cp -v "${CONFIG_DIR}/virtio-backend.json" "${dest_dir}/virtio-backend.json"
    if [ ! -f "${WORKSPACE_ROOT}/platform/riscv64/qemu-plic/image/virtdisk/rootfs2.ext4" ]; then
        sudo sed -i 's|"/dev/vdb"|"rootfs2.ext4"|' "${dest_dir}/virtio-backend.json"
    fi
    sudo cp -v "${CONFIG_DIR}/zone1-linux-virtio.json" "${dest_dir}/zone1-linux-virtio.json"
    # Test artifacts
    sudo cp -v ${TEST_DIR}/testcase/* "${test_dest}/testcase/"
    sudo cp -v "${TEST_DIR}/textract_dmesg.sh" "${test_dest}/"
    sudo cp -v "${TEST_DIR}/tresult.sh" "${test_dest}/"
    # Boot zone1 shells
    sudo cp -v "${TEST_DIR}/boot_zone1.sh" "${dest_dir}/"
    sudo cp -v "${TEST_DIR}/screen_zone1.sh" "${dest_dir}/"

    # Verify deployment
    echo "=== Deployed files list ==="
    sudo find "${dest_dir}" -ls

}

umount_rootfs() {
    echo "=== Umounting rootfs ==="
    if mountpoint -q "${ROOTFS_DIR}"; then
        sudo umount "${ROOTFS_DIR}"
    fi
}

# ========================
# Main Execution Flow
# ========================
(
    cd "${WORKSPACE_ROOT}/platform/riscv64/qemu-plic/image/virtdisk"
    
    # Setup environment
    mount_rootfs
    prepare_sources
    trap umount_rootfs EXIT TERM
    
    # Build process
    if ! build_hvisor_tool; then
        echo "ERROR: Build failed" >&2
        exit 1
    fi
    
    # Deployment
    deploy_artifacts

) || exit 1