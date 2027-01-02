# hvisor development environment (built locally; no prebuilt image is published)
#
# International network:
#   docker build -t hvisor-dev -f docker/Dockerfile .
# China network (docker.1ms.run has been verified):
#   docker build -t hvisor-dev -f docker/Dockerfile \
#     --build-arg BASE_IMAGE=docker.1ms.run/library/ubuntu:26.04 \
#     --build-arg RUSTUP_INIT_URL=https://rsproxy.cn/rustup-init.sh \
#     --build-arg RUSTUP_DIST_SERVER=https://rsproxy.cn \
#     --build-arg RUSTUP_UPDATE_ROOT=https://rsproxy.cn/rustup \
#     .

ARG BASE_IMAGE=ubuntu:26.04
FROM ${BASE_IMAGE}

ENV DEBIAN_FRONTEND=noninteractive

# qemu-hwe from 26.04 (currently 10.2.x, which satisfies the RISC-V rva23s64
# requirement of >= 10.1). The four cross toolchains cover the aarch64 /
# riscv64 / loongarch64 / x86_64 hvisor-tool builds. Cross libc/kernel
# headers are needed by hvisor-tool because apt runs with
# --no-install-recommends.
#
# The mmdebstrap-based foreign-architecture rootfs workflow (chroot mode)
# relies on binfmt_misc registration and container mount privileges. In
# Ubuntu 26.04 qemu-user-static is a virtual package provided by
# qemu-user-binfmt-hwe; qemu-user-hwe supplies the static emulators.
# Installing qemu-user-binfmt-hwe only ships binfmt configuration files and
# does not register them in a plain container. Use the -hwe variants to match
# the qemu-system-hwe packages.
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl wget xz-utils git \
        build-essential flex bison bc libssl-dev libelf-dev \
        python3 python3-venv gnupg arch-test \
        device-tree-compiler u-boot-tools \
        qemu-system-hwe qemu-utils-hwe qemu-user-hwe qemu-user-binfmt-hwe \
        gcc-aarch64-linux-gnu gcc-riscv64-linux-gnu gcc-loongarch64-linux-gnu gcc-x86-64-linux-gnu \
        libc6-dev-arm64-cross linux-libc-dev-arm64-cross \
        libc6-dev-riscv64-cross linux-libc-dev-riscv64-cross \
        libc6-dev-loong64-cross linux-libc-dev-loong64-cross \
        libc6-dev-amd64-cross linux-libc-dev-amd64-cross \
        e2fsprogs cpio gzip busybox-static tio \
        mmdebstrap debian-archive-keyring \
    && rm -rf /var/lib/apt/lists/*

# rustup is installed here; the toolchain itself comes from rust-toolchain.toml
# below. All three URLs can be overridden for mirrors, see the examples at the
# top of this file.
ARG RUSTUP_INIT_URL=https://sh.rustup.rs
ARG RUSTUP_DIST_SERVER=https://static.rust-lang.org
ARG RUSTUP_UPDATE_ROOT=https://static.rust-lang.org/rustup
ENV RUSTUP_DIST_SERVER=${RUSTUP_DIST_SERVER}
ENV RUSTUP_UPDATE_ROOT=${RUSTUP_UPDATE_ROOT}

RUN curl --proto '=https' --tlsv1.2 -sSf "${RUSTUP_INIT_URL}" \
        | sh -s -- -y --default-toolchain none
ENV PATH="/root/.cargo/bin:${PATH}"

COPY rust-toolchain.toml /tmp/rust-toolchain.toml
RUN cd /tmp && rustup toolchain install && rm -f /tmp/rust-toolchain.toml
WORKDIR /workspace
CMD ["bash"]
