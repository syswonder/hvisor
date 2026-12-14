# Defaults come from .config when present; explicit BID/ARCH/BOARD still win.
ARCH ?= $(shell grep -m1 'ARCH=' .config 2>/dev/null | cut -d= -f2-)
LOG ?= info
STATS ?= off
PORT ?= 2333
MODE ?= release
BOARD ?= $(shell grep -m1 'BOARD=' .config 2>/dev/null | cut -d= -f2-)
BID ?=
ptest ?=

# `make` builds everything by default; `make ptest=<irq|net|mem|blk>` runs that
# benchmark instead. Set explicitly so that adding a target above `all` cannot
# silently change what a bare `make` does.
ifeq ($(origin ptest),command line)
ifneq ($(strip $(ptest)),)
.DEFAULT_GOAL := ptest
else
.DEFAULT_GOAL := all
endif
else
.DEFAULT_GOAL := all
endif

# if user uses `make ID=aarch64/qemu-gicv2`, we parse it into ARCH and BOARD
ifeq ($(strip $(BID)),)
	# Keep the effective selection from .config or the command line.
else
	ARCH := $(shell echo $(BID) | cut -d'/' -f1)
	BOARD := $(shell echo $(BID) | cut -d'/' -f2)
endif

ifeq ($(strip $(ARCH)),)
	ARCH := aarch64
endif
ifeq ($(strip $(BOARD)),)
	BOARD := qemu-gicv3
endif

ifeq ($(ARCH),aarch64)
    RUSTC_TARGET := aarch64-unknown-none-softfloat
	GDB_ARCH := aarch64
else ifeq ($(ARCH),riscv64)
	RUSTC_TARGET := riscv64imac-unknown-none-elf
	GDB_ARCH := riscv:rv64
else ifeq ($(ARCH),loongarch64)
	RUSTC_TARGET := loongarch64-unknown-none-softfloat
	GDB_ARCH := loongarch64
else ifeq ($(ARCH),x86_64)
	RUSTC_TARGET := x86_64-unknown-none
	GDB_ARCH := i386:x86-64
else
	$(error ERROR: Unsupported ARCH value: $(ARCH))
endif

HOST_TRIPLE := $(shell rustc -vV | sed -n 's/^host: //p')
LLVM_TOOLS := $(shell rustc --print sysroot)/lib/rustlib/$(HOST_TRIPLE)/bin
OBJCOPY ?= $(LLVM_TOOLS)/llvm-objcopy
NM ?= $(LLVM_TOOLS)/llvm-nm

export MODE
export LOG
export ARCH
export BOARD
export BID
export RUSTC_TARGET

# Build paths
build_path := target/$(RUSTC_TARGET)/$(MODE)
hvisor_elf := $(build_path)/hvisor
hvisor_bin := $(build_path)/hvisor.bin
image_dir  := platform/$(ARCH)/$(BOARD)/image
test_dir := ./platform/$(ARCH)/$(BOARD)/test
perftest_tdownload := $(test_dir)/perftest/tdownload_all.sh
systemtest_tdownload := $(test_dir)/systemtest/tdownload_all.sh

# Build arguments
build_args := 
build_args += --target $(RUSTC_TARGET)
build_args += -Z build-std=core,alloc
build_args += -Z build-std-features=compiler-builtins-mem

ifeq ($(MODE), release)
  build_args += --release
endif

# color code
COLOR_GREEN := $(shell tput setaf 2)
COLOR_RED := $(shell tput setaf 1)
COLOR_YELLOW := $(shell tput setaf 3)
COLOR_BLUE := $(shell tput setaf 4)
COLOR_BOLD := $(shell tput bold)
COLOR_RESET := $(shell tput sgr0)

# Defconfig / menuconfig: see tools/kconfig/kconfig_cli.py
kconfig_python := tools/kconfig/.venv/bin/python

# Targets
.PHONY: all elf disa run gdb monitor clean clean-arch clean-hvisor tools rootfs vscode ci-check ci-run defconfig menuconfig savedefconfig ensure_config kconfig_venv check-hv-mem-overlap

# Config generation and defconfig mutate shared files. Keep prerequisites
# serialized even when the user passes -j; cargo itself is still invoked once.
.NOTPARALLEL:

# `all` must stay the first target: a bare `make` runs the first target in this file.
# `vscode` is deliberately not a dependency: it only refreshes editor settings and
# must never rewrite .config (or force a rebuild) as a side effect of a normal build.
all: ensure_config gen_cargo_config $(hvisor_bin) check-hv-mem-overlap
	@printf "\n"
	@printf "$(COLOR_GREEN)$(COLOR_BOLD)hvisor build summary:$(COLOR_RESET)\n"
	@printf "%-10s %s\n" "ARCH            =" "$(COLOR_BOLD)$(ARCH)$(COLOR_RESET)"
	@printf "%-10s %s\n" "BOARD           =" "$(COLOR_BOLD)$(BOARD)$(COLOR_RESET)"
	@printf "%-10s %s\n" "BID             =" "$(COLOR_BOLD)$(BID)$(COLOR_RESET)"
	@printf "%-10s %s\n" "LOG             =" "$(COLOR_BOLD)$(LOG)$(COLOR_RESET)"
	@printf "%-10s %s\n" "DEFCONFIG       =" "$(COLOR_BOLD)platform/$(ARCH)/$(BOARD)/kconfig/defconfig$(COLOR_RESET)"
	@printf "%-10s %s\n" "RUSTC_TARGET    =" "$(COLOR_BOLD)$(RUSTC_TARGET)$(COLOR_RESET)"
	@printf "%-10s %s\n" "BUILD_PATH      =" "$(COLOR_BOLD)$(build_path)$(COLOR_RESET)"
	@printf "%-10s %s\n" "HVISON_BIN_SIZE =" "$(COLOR_BOLD)$(shell du -h $(hvisor_bin) | cut -f1)$(COLOR_RESET)"
	@start_addr=$$($(NM) $(hvisor_elf) | grep skernel | awk '{print $$1}'); \
	 end_addr=$$($(NM) $(hvisor_elf) | grep __hv_end | awk '{print $$1}'); \
	 size=$$(echo "obase=16; ibase=16; $$(echo $$end_addr | tr 'a-z' 'A-Z') - $$(echo $$start_addr | tr 'a-z' 'A-Z')" | bc | tr 'A-Z' 'a-z'); \
	 printf "%-10s %s\n" "START_ADDR      =" "$(COLOR_BOLD)0x$$start_addr$(COLOR_RESET)"; \
	 printf "%-10s %s\n" "MEM_SIZE        =" "$(COLOR_BOLD)0x$$size$(COLOR_RESET)"; \
	 printf "%-10s %s\n" "END_ADDR        =" "$(COLOR_BOLD)0x$$end_addr$(COLOR_RESET)"
	@printf "%-10s %s\n" "BUILD TIME      =" "$(COLOR_BOLD)$(shell date)$(COLOR_RESET)"
	@printf "\n"
	@printf "$(COLOR_GREEN)$(COLOR_BOLD)hvisor build success!$(COLOR_RESET)\n"

kconfig_venv:
	@if [ ! -x $(kconfig_python) ]; then \
		echo "$(COLOR_YELLOW)Creating tools/kconfig/.venv (kconfiglib)...$(COLOR_RESET)"; \
		./tools/kconfig/bootstrap_venv.sh; \
	fi

# .config is the single source of truth for the effective ARCH/BOARD/BID.
# Make ARCH/BOARD/BID express the requested selection; ensure_config
# regenerates .config only when the request differs from the file.
ensure_config:
	@CONFIG_ARCH=; CONFIG_BOARD=; \
	if [ -f .config ]; then \
		CONFIG_ARCH=$$(grep '^# ARCH=' .config 2>/dev/null | head -1 | sed 's/^# ARCH=//'); \
		[ -n "$$CONFIG_ARCH" ] || CONFIG_ARCH=$$(grep '^ARCH=' .config | head -1 | cut -d'=' -f2); \
		CONFIG_BOARD=$$(grep '^# BOARD=' .config 2>/dev/null | head -1 | sed 's/^# BOARD=//'); \
		[ -n "$$CONFIG_BOARD" ] || CONFIG_BOARD=$$(grep '^BOARD=' .config | head -1 | cut -d'=' -f2); \
	fi; \
	if [ ! -f .config ]; then \
		echo "$(COLOR_YELLOW)No .config; running defconfig for $(ARCH)/$(BOARD)$(COLOR_RESET)"; \
		$(MAKE) --no-print-directory defconfig; \
	elif [ "$$CONFIG_ARCH" != "$(ARCH)" ] || [ "$$CONFIG_BOARD" != "$(BOARD)" ]; then \
		echo "$(COLOR_YELLOW)$(COLOR_BOLD)ARCH or BOARD changed (OLD: $$CONFIG_ARCH/$$CONFIG_BOARD, NEW: $(ARCH)/$(BOARD)), reloading defconfig (reusing target/ cache)...$(COLOR_RESET)"; \
		$(MAKE) --no-print-directory defconfig; \
	fi

defconfig: kconfig_venv
	@rm -f $(hvisor_bin) $(hvisor_bin).tmp
	@$(kconfig_python) tools/kconfig/kconfig_cli.py defconfig

menuconfig: kconfig_venv
	@$(kconfig_python) tools/kconfig/kconfig_cli.py menuconfig

savedefconfig:
	@./tools/kconfig/save_defconfig.sh "$(ARCH)" "$(BOARD)"

gen_cargo_config:
	@printf "$(COLOR_GREEN)$(COLOR_BOLD)generating .cargo/config.toml...$(COLOR_RESET)\n"
	@chmod +x tools/kconfig/host_config.sh 2>/dev/null || true
	./tools/kconfig/host_config.sh cargo
	@printf "$(COLOR_GREEN)$(COLOR_BOLD)generating .cargo/config.toml success!$(COLOR_RESET)\n"

check-hv-mem-overlap: $(hvisor_bin) platform/$(ARCH)/$(BOARD)/board.rs
	@printf "$(COLOR_GREEN)$(COLOR_BOLD)checking hvisor memory vs root zone regions...$(COLOR_RESET)\n"
	@python3 tools/check_hv_mem_overlap.py $(hvisor_elf) platform/$(ARCH)/$(BOARD)/board.rs && \
		printf "$(COLOR_GREEN)$(COLOR_BOLD)check passed!$(COLOR_RESET)\n" || \
		(printf "$(COLOR_RED)$(COLOR_BOLD)OVERLAP DETECTED! See details above.$(COLOR_RESET)\n" && \
		 false)

# Generate .vscode/settings.json from the existing .config only. Run
# `make defconfig` first if .config is missing or belongs to another board.
vscode: kconfig_venv
	@test -f .config || { echo "ERROR: missing .config; run 'make defconfig' first" >&2; exit 1; }
	@if [ -n "$(BID)" ]; then \
		cfg_bid=$$(sed -n 's/^# BID=//p' .config | head -1); \
		[ "$$cfg_bid" = "$(BID)" ] || { echo "ERROR: BID=$(BID) does not match .config ($$cfg_bid); run make defconfig first" >&2; exit 1; }; \
	fi
	@if [ -n "$(filter command line environment,$(origin ARCH))" ]; then \
		cfg_arch=$$(sed -n 's/^# ARCH=//p' .config | head -1); \
		[ "$(ARCH)" = "$$cfg_arch" ] || { echo "ERROR: ARCH=$(ARCH) does not match .config ($$cfg_arch); run make defconfig first" >&2; exit 1; }; \
	fi
	@if [ -n "$(filter command line environment,$(origin BOARD))" ]; then \
		cfg_board=$$(sed -n 's/^# BOARD=//p' .config | head -1); \
		[ "$(BOARD)" = "$$cfg_board" ] || { echo "ERROR: BOARD=$(BOARD) does not match .config ($$cfg_board); run make defconfig first" >&2; exit 1; }; \
	fi
	@printf "$(COLOR_GREEN)$(COLOR_BOLD)generating .vscode/settings.json...$(COLOR_RESET)\n"
	@$(MAKE) --no-print-directory gen_cargo_config
	@chmod +x tools/kconfig/host_config.sh 2>/dev/null || true
	./tools/kconfig/host_config.sh vscode
	@printf "$(COLOR_GREEN)$(COLOR_BOLD)generating .vscode/settings.json success!$(COLOR_RESET)\n"

elf: ensure_config gen_cargo_config
	cargo build $(build_args)

ci-check: ensure_config gen_cargo_config
	cargo check $(build_args)

disa:
	readelf -a $(hvisor_elf) > hvisor-elf.txt
	rust-objdump --disassemble --source --line-numbers $(hvisor_elf) > hvisor.asm

run: all
	$(QEMU) $(QEMU_ARGS)

ci-run: all
	@mkdir -p "$(CURDIR)/.qemu"
	$(MAKE) run QEMU_ARGS+='$(subst -nographic,-display none,$(filter-out -s -S -serial mon:stdio,$(QEMU_ARGS))) -monitor none -chardev socket,id=char0,path=$(CURDIR)/.qemu/qemu.sock,server=on,wait=$(or $(CI_QEMU_SERIAL_WAIT),off) -serial chardev:char0'

gdb: all
	$(QEMU) $(QEMU_ARGS) -s -S

show-features:
	rustc --print=target-features --target=$(RUSTC_TARGET)

monitor:
	gdb-multiarch \
		-ex 'file $(hvisor_elf)' \
		-ex 'set arch $(GDB_ARCH)' \
		-ex 'target remote:1234'

jlink-server:
	JLinkGDBServer -select USB -if JTAG -device Cortex-A53 -port 1234

TFTP_DIR ?= ~/tftp

cp: $(hvisor_bin)
	mkdir -p $(TFTP_DIR)
	cp $(hvisor_bin) $(TFTP_DIR)/

test-pre: download-test-img
	chmod +x platform/$(ARCH)/$(BOARD)/test/runner.sh
	@echo "added execute permission to test runner.sh for board $(BOARD)"

fmt: all
	cargo fmt --all
	@echo "your code has been formatted"

clippy: ensure_config gen_cargo_config
	cargo clippy $(build_args)

flash-img:
# run this will erase all environment for uboot, be careful
# the flash.img in repo will contains the correct bootcmd
	qemu-img create -f raw flash.img 64M

download-test-img:
# first check whether the file exists
	@if [ ! -f "flash.img" ]; then echo "\nflash.img not found, downloading...\n" && \
		wget https://github.com/enkerewpo/hvisor-uboot-env-img/releases/download/v20241227/flash.img.partial && \
		./tools/extract.sh ; \
	else echo "\nflash.img found\n"; \
	fi

test: test-pre ensure_config gen_cargo_config
	cargo test $(build_args) -vv

stest: test-pre ensure_config gen_cargo_config
	./platform/$(ARCH)/$(BOARD)/test/systemtest/tcompiledtb.sh
	./platform/$(ARCH)/$(BOARD)/test/systemtest/tdownload_all.sh
	./platform/$(ARCH)/$(BOARD)/test/systemtest/trootfs_deploy.sh
	./platform/$(ARCH)/$(BOARD)/test/systemtest/tstart.sh

# Performance benchmark: data collection only, does not affect pass/fail.
# Calls systemtest scripts for DTS, then perftest/tdownload_all.sh when present
# (fallback to systemtest/tdownload_all.sh), and perftest/trootfs_deploy.sh.
perf: test-pre ensure_config gen_cargo_config
	./platform/$(ARCH)/$(BOARD)/test/systemtest/tcompiledtb.sh
	@if [ -x "$(perftest_tdownload)" ]; then \
		$(perftest_tdownload); \
	else \
		$(systemtest_tdownload); \
	fi
	./platform/$(ARCH)/$(BOARD)/test/perftest/trootfs_deploy.sh
	./platform/$(ARCH)/$(BOARD)/test/perftest/tstart.sh

# Prepare perf image only: reuse existing rootfs img when present, download
# missing assets, deploy benchmark scripts/tools into image, and print path.
perf-prepare-img: test-pre ensure_config gen_cargo_config
	./platform/$(ARCH)/$(BOARD)/test/systemtest/tcompiledtb.sh
	@if [ -x "$(perftest_tdownload)" ]; then \
		$(perftest_tdownload); \
	else \
		$(systemtest_tdownload); \
	fi
	@ROOTFS_EXT4="platform/$(ARCH)/$(BOARD)/image/virtdisk/rootfs1.ext4"; \
	 ROOTFS_ZIP="rootfs1.zip"; \
	 if [ ! -f "$$ROOTFS_EXT4" ]; then \
		echo "WARN: $$ROOTFS_EXT4 not found after download, trying unzip $$ROOTFS_ZIP"; \
		if [ -f "$$ROOTFS_ZIP" ]; then \
			unzip -qo "$$ROOTFS_ZIP" -d "platform/$(ARCH)/$(BOARD)/image/virtdisk"; \
		else \
			echo "ERROR: missing $$ROOTFS_EXT4 and $$ROOTFS_ZIP"; \
			exit 1; \
		fi; \
	 fi; \
	 if [ ! -f "$$ROOTFS_EXT4" ]; then \
		echo "ERROR: still missing $$ROOTFS_EXT4 after unzip"; \
		exit 1; \
	 fi
	./platform/$(ARCH)/$(BOARD)/test/perftest/trootfs_deploy.sh
	@echo "READY_IMG=$(PWD)/platform/$(ARCH)/$(BOARD)/image/virtdisk/rootfs1.ext4"

# Run a single perf benchmark (assumes perf image is already prepared).
# Before test start, rebuild hvisor-tool and deploy artifacts into rootfs.
# Usage: make ptest=irq | make ptest=net | make ptest=mem | make ptest=blk
ptest: ptest-check
	./platform/$(ARCH)/$(BOARD)/test/systemtest/tcompiledtb.sh
	./platform/$(ARCH)/$(BOARD)/test/perftest/trootfs_deploy.sh
	@if [ "$(ptest)" = "blk" ]; then \
		expect -f ./platform/$(ARCH)/$(BOARD)/test/perftest/tstart_blk.sh; \
	else \
		PTEST=$(ptest) expect -f ./platform/$(ARCH)/$(BOARD)/test/perftest/tstart_one.sh; \
	fi

# Run a single perf benchmark without image prepare step.
ptest-only: ptest-check
	@if [ "$(ptest)" = "blk" ]; then \
		expect -f ./platform/$(ARCH)/$(BOARD)/test/perftest/tstart_blk.sh; \
	else \
		PTEST=$(ptest) expect -f ./platform/$(ARCH)/$(BOARD)/test/perftest/tstart_one.sh; \
	fi

ptest-check:
	@if [ -z "$(ptest)" ]; then \
		echo "ERROR: ptest is empty. Use: make ptest=irq|net|mem|blk"; \
		exit 1; \
	fi
	@if [ "$(BOARD)" != "qemu-plic" ] && [ "$(BOARD)" != "qemu-gicv3" ]; then \
		echo "ERROR: ptest only supports BOARD=qemu-plic|qemu-gicv3 (current: $(BOARD))"; \
		exit 1; \
	fi
	@if [ "$(ptest)" != "irq" ] && [ "$(ptest)" != "net" ] && [ "$(ptest)" != "mem" ] && [ "$(ptest)" != "blk" ]; then \
		echo "ERROR: unsupported ptest='$(ptest)'. Use irq|net|mem|blk"; \
		exit 1; \
	fi

dtb:
	@echo "building device tree at platform/$(ARCH)/$(BOARD)/image/dts"
	@if [ ! -d "platform/$(ARCH)/$(BOARD)/image/dts" ]; then echo "ERROR: dts directory not found"; exit 1; fi
	make -C platform/$(ARCH)/$(BOARD)/image/dts

clean:
	cargo clean
	rm -f .config
	rm -f .cargo/config.toml
	rm -f src/platform/__board.rs

# Remove every build artifact for the target selected by Make/.config.
clean-arch:
	rm -rf target/$(RUSTC_TARGET)

# Remove only hvisor artifacts for the target/MODE selected by Make/.config
# (keeps dependency artifacts and .config).
clean-hvisor:
	rm -rf $(build_path)/build/hvisor-* $(build_path)/deps/hvisor-* $(build_path)/.fingerprint/hvisor-*
	rm -f $(build_path)/hvisor $(build_path)/hvisor.d $(build_path)/hvisor.bin $(build_path)/hvisor.bin.tmp

include platform/$(ARCH)/$(BOARD)/platform.mk
