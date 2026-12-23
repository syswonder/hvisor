obj-m += hvisor.o
obj-m += ivc.o
ccflags-y += -I$(src)/../../../abi/include
ccflags-y += -I$(src)/../../common/include
ccflags-y += -Wno-unused-variable
ccflags-y += -Wno-unused-function
ccflags-y += -fno-stack-protector
ccflags-y += -Wno-declaration-after-statement

ifndef CROSS_COMPILE
	ifeq ($(ARCH), arm64)
		CROSS_COMPILE := aarch64-none-linux-gnu-
	else ifeq ($(ARCH), riscv)
		CROSS_COMPILE := riscv64-unknown-linux-gnu-
	else ifeq ($(ARCH), loongarch)
		CROSS_COMPILE := loongarch64-unknown-linux-gnu-
	else ifeq ($(ARCH), x86_64)
		CROSS_COMPILE := x86_64-linux-gnu-
	endif
endif

ifeq ($(ARCH), loongarch)
	ccflags-y += -DLOONGARCH64
endif

hvisor-y := hvisor_main.o virtio_pci_backend.o virtio_pci_blk_backend.o
hvisor-y += virtio/scmi/server.o virtio/scmi/clock.o virtio/scmi/reset.o virtio/scmi/power.o
ivc-y := ivc_driver.o

.SECONDARY: \
        $(obj)/hivc_template.dtb.S \
        $(obj)/hivc_template.dtb

.PHONY: all clean

all:
	make ARCH=$(ARCH) CROSS_COMPILE=$(CROSS_COMPILE) -C $(KDIR) M=$(shell pwd) modules
 
clean:
	make -C $(KDIR) M=$(shell pwd) clean