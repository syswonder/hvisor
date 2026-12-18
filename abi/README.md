# hvisor-abi

Single source of truth for ABI definitions shared between `hvisor` and `hvisor-tool`.

## Layout

- `src/hypervisor/`: Cross-privilege hypervisor ABI (hypercall numbers, zone configuration, virtio-mmio bridge, IVC).
- `src/uapi/`: Linux kernel driver (`hvisor.ko` / `ivc.ko`) to userspace ioctl argument structures.
- `src/virtio/`: Guest-visible VirtIO transport definitions (MMIO/PCI register constants, feature/status bits, virtqueue memory layout), plus the private hvisor-to-backend control protocol (`virtio::backend`).
- `include/hvisor_abi.h`: Generated C header consumed by both userspace (`<stdint.h>`) and kernel modules (`<linux/types.h>`).

## Updating the ABI

1. Edit the definitions in `abi/src/`.
2. Bump `CONFIG_MAGIC_VERSION` whenever `*ZoneConfig` or any embedded arch config layout changes.
3. Regenerate the C header and verify layout parity:

```bash
./abi/generate-header.sh
./abi/check.sh
```
