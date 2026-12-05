# 开发容器

`docker/Dockerfile` 用于构建 hvisor 的 Linux 开发镜像。镜像在本地构建，仓库不发布预构建镜像。

镜像包含：

- rustup，构建镜像时从 `rust-toolchain.toml` 安装工具链；
- `hvisor-tool` 需要的 aarch64、riscv64、loongarch64、x86_64 四套交叉工具链；
- QEMU、`dtc`、`u-boot-tools`、`mmdebstrap`、`e2fsprogs` 等工具。

## 构建

```bash
docker build -t hvisor-dev -f docker/Dockerfile .
```

如果 Ubuntu 或 rustup 的默认地址较慢，可以覆盖基础镜像和 rustup 地址：

```bash
docker build -t hvisor-dev -f docker/Dockerfile \
  --build-arg BASE_IMAGE=docker.1ms.run/library/ubuntu:26.04 \
  --build-arg RUSTUP_INIT_URL=https://rsproxy.cn/rustup-init.sh \
  --build-arg RUSTUP_DIST_SERVER=https://rsproxy.cn \
  --build-arg RUSTUP_UPDATE_ROOT=https://rsproxy.cn/rustup \
  .
```

## 运行

容器内约定仓库位于 `/workspace/hvisor`，可选的 Linux 源码树位于 `/workspace/linux`。下面的 `hvisor_path`、`linux_path` 都是必须由用户传入的宿主机绝对路径；未设置时 `:?` 会直接报错退出。

### 挂载 hvisor 和 Linux

两棵源码树可以在同一个父目录，也可以在不同目录；分别挂载即可，Docker 会自动创建挂载点：

```bash
docker run --rm -it \
  -v "${hvisor_path:?请设置 hvisor_path 为 hvisor 仓库路径}:/workspace/hvisor" \
  -v "${linux_path:?请设置 linux_path 为 linux 源码路径}:/workspace/linux" \
  hvisor-dev bash
```

### 只挂载 hvisor

```bash
docker run --rm -it -v "$PWD:/workspace/hvisor" hvisor-dev bash
```

然后构建，例如：

```bash
cd hvisor
make BID=aarch64/qemu-gicv3 MODE=release all
```

构建 `hvisor-tool` 时用 `KDIR` 指向挂载的内核树，例如 `KDIR=/workspace/linux`。

### KVM（可选）

在带有 `/dev/kvm` 的 Linux 主机上，可以把它传给容器，加速 x86_64 guest：

```bash
docker run --rm -it --device /dev/kvm \
  -v "$PWD:/workspace/hvisor" hvisor-dev bash
```

其他架构使用 QEMU TCG，不需要 KVM。

### TAP 网络（virtio 测试）

带 virtio-net 设备的测试会在宿主机上创建 TAP 接口，容器需要 TUN 设备和
`NET_ADMIN` 权限：

```bash
docker run --rm -it \
  --device /dev/net/tun --cap-add NET_ADMIN \
  -v "$PWD:/workspace/hvisor" hvisor-dev bash
```

## 说明

- 容器内是 `root`，在 Linux 上用 bind mount 构建时，产物在宿主机上属于 `root`。
- Docker 会自动创建不存在的挂载点，只有需要内核源码树时才要挂载 `/workspace/linux`。
- 如果用的是 `git worktree`，`.git` 文件指向仓库外部路径，需要额外挂载主仓库（或 workspace 父目录）。
- `llvm-objcopy` / `llvm-nm` 由 `llvm-tools-preview` 组件提供。
- `hvisor-tool` 默认使用 vendor 工具链前缀；本镜像安装的是发行版交叉包，需要时传 `CROSS_COMPILE=<triple>-linux-gnu-`（例如 `loongarch64-linux-gnu-`）。
- 该镜像目前不参与 CI，需要在本地构建。
