QEMU := qemu-system-aarch64

zone0_dtb := $(image_dir)/dts/zone0.dtb
QEMU_ARGS := -machine virt,gic-version=3,virtualization=on,iommu=smmuv3
MESSAGE := "Note: Feature contains gicv3"

FSIMG1 := $(image_dir)/virtdisk/rootfs1.ext4
FSIMG2 := $(image_dir)/virtdisk/rootfs2.ext4

zone0_kernel := $(image_dir)/kernel/Image

QEMU_ARGS += -global arm-smmuv3.stage=2

QEMU_ARGS += -cpu cortex-a72
QEMU_ARGS += -smp 4
QEMU_ARGS += -m 2G
QEMU_ARGS += -nographic
# Enter arch_entry directly. The guest kernel and DTB stay at the board.rs addresses.
QEMU_ARGS += -kernel $(hvisor_elf)

QEMU_ARGS += -device loader,file="$(zone0_kernel)",addr=0xa0400000,force-raw=on
QEMU_ARGS += -device loader,file="$(zone0_dtb)",addr=0xa0000000,force-raw=on

# Attach rootfs1 on bus.29 (0xa003a00, IRQ 77) and optional rootfs2 on bus.31
# (0xa003e00, IRQ 79) so DT probe order maps rootfs1 -> /dev/vda, rootfs2 -> /dev/vdb.
QEMU_ARGS += -drive if=none,file=$(FSIMG1),id=Xa003a00,format=raw
QEMU_ARGS += -device virtio-blk-device,drive=Xa003a00,bus=virtio-mmio-bus.29
ifneq ($(wildcard $(FSIMG2)),)
QEMU_ARGS += -drive if=none,file=$(FSIMG2),id=Xa003e000,format=raw
QEMU_ARGS += -device virtio-blk-device,drive=Xa003e000,bus=virtio-mmio-bus.31
endif

$(hvisor_bin): elf
	$(OBJCOPY) $(hvisor_elf) --strip-all -O binary $(hvisor_bin)

QEMU_ARGS += -netdev type=user,id=net1
QEMU_ARGS += -device virtio-net-pci,netdev=net1,disable-legacy=on,disable-modern=off,iommu_platform=on

# QEMU_ARGS += -device pci-testdev

QEMU_ARGS += -netdev type=user,id=net2
QEMU_ARGS += -device virtio-net-pci,netdev=net2,disable-legacy=on,disable-modern=off,iommu_platform=on

QEMU_ARGS += -netdev type=user,id=net3
QEMU_ARGS += -device virtio-net-pci,netdev=net3,disable-legacy=on,disable-modern=off,iommu_platform=on