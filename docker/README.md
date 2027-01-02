# Development container

`docker/Dockerfile` builds a Linux development image for hvisor. The image is
built locally; the project does not publish a prebuilt one.

It contains:

- rustup; the toolchain is installed from `rust-toolchain.toml` at image build time;
- the aarch64, riscv64, loongarch64 and x86_64 cross toolchains used by `hvisor-tool`, including their libc and Linux UAPI headers;
- `gnupg` and `arch-test` for `mmdebstrap`;
- static qemu-user emulators and their binfmt registration configs;
- QEMU, `dtc`, `u-boot-tools`, `mmdebstrap`, `e2fsprogs` and related tools.

## Build

```bash
docker build -t hvisor-dev -f docker/Dockerfile .
```

For networks where the default Ubuntu and rustup endpoints are slow, override
the base image and the rustup URLs:

```bash
docker build -t hvisor-dev -f docker/Dockerfile \
  --build-arg BASE_IMAGE=docker.1ms.run/library/ubuntu:26.04 \
  --build-arg RUSTUP_INIT_URL=https://rsproxy.cn/rustup-init.sh \
  --build-arg RUSTUP_DIST_SERVER=https://rsproxy.cn \
  --build-arg RUSTUP_UPDATE_ROOT=https://rsproxy.cn/rustup \
  .
```

## Run

Inside the container the repository is expected at `/workspace/hvisor`; an
optional Linux tree goes to `/workspace/linux`. The `hvisor_path` and
`linux_path` variables below are required absolute host paths; the `:?` form
aborts with a message when they are unset.

### Mount hvisor and Linux

The two trees can share a parent directory or live in different directories.
Mount them independently; Docker creates the missing mount points:

```bash
docker run --rm -it \
  -v "${hvisor_path:?set hvisor_path to the hvisor checkout}:/workspace/hvisor" \
  -v "${linux_path:?set linux_path to the linux checkout}:/workspace/linux" \
  hvisor-dev bash
```

### hvisor only

```bash
docker run --rm -it -v "$PWD:/workspace/hvisor" hvisor-dev bash
```

Then build, for example:

```bash
cd hvisor
make BID=aarch64/qemu-gicv3 MODE=release all
```

For `hvisor-tool`, point `KDIR` at the mounted kernel tree, for example
`KDIR=/workspace/linux`.

### KVM (optional)

On a Linux host with `/dev/kvm`, pass it through to speed up x86_64 guests:

```bash
docker run --rm -it --device /dev/kvm \
  -v "$PWD:/workspace/hvisor" hvisor-dev bash
```

Other architectures run under QEMU TCG and do not need KVM.

### TAP networking (virtio tests)

Tests that attach a virtio-net device use a host TAP interface. The container
needs the TUN device and `NET_ADMIN`:

```bash
docker run --rm -it \
  --device /dev/net/tun --cap-add NET_ADMIN \
  -v "$PWD:/workspace/hvisor" hvisor-dev bash
```

### Cross-architecture rootfs builds

Building a Debian rootfs for another architecture with `mmdebstrap` (in its
chroot mode) runs target-architecture package maintainer scripts inside the
new rootfs. The host must therefore have `binfmt_misc` registered for the
target architecture, and the container needs mount privileges, for example:

```bash
docker run --rm -it \
  --cap-add SYS_ADMIN \
  --security-opt seccomp=unconfined \
  --security-opt apparmor=unconfined \
  -v "$PWD:/workspace/hvisor" \
  hvisor-dev bash
```

The image provides `/usr/bin/qemu-*` and `/usr/lib/binfmt.d/*.conf` through
`qemu-user-hwe` and `qemu-user-binfmt-hwe`, but a plain container does not
register those entries. Installing the package or bind-mounting the host's
`binfmt_misc` directory does not create a registration; register the target
architecture on the host before starting the container. `mmdebstrap`'s
chrootless mode can build without executing target binaries, but it is much
more limited; the normal rootfs workflow needs the host registration.

## Notes

- The container runs as `root`; files created in a bind-mounted Linux checkout
  are owned by `root` on the host.
- Docker creates missing mount targets, so `/workspace/linux` only needs to be
  mounted when a kernel tree is used.
- If the checkout is a `git worktree`, its `.git` file points outside the
  repository; mount the main repository (or the workspace parent) as well.
- `llvm-objcopy` / `llvm-nm` are provided by the `llvm-tools-preview` component.
- `hvisor-tool` defaults to vendor toolchain prefixes; with the distro cross packages installed here, pass `CROSS_COMPILE=<triple>-linux-gnu-` when needed (for example `loongarch64-linux-gnu-`).
- The image is not used by CI yet; build it locally.
