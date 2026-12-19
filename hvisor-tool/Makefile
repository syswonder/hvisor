KDIR ?=
ARCH ?= arm64
LOG ?= LOG_INFO
DEBUG ?= n
VIRTIO_GPU ?= n
VIRTIO_SCMI ?= n
LIBC ?= gnu
USE_RUST_TOOL ?= n
RUST_LIBDRM_DIR ?=

export KDIR
export ARCH
export LOG
export VIRTIO_GPU
export VIRTIO_SCMI
export LIBC
export USE_RUST_TOOL

ifeq ($(VIRTIO_GPU), y)
  ifeq ($(ARCH), arm64)
    RUST_TARGET := aarch64-unknown-linux-gnu
    RUST_DEFAULT_LINKER := aarch64-linux-gnu-gcc
  else ifeq ($(ARCH), riscv)
    RUST_TARGET := riscv64gc-unknown-linux-gnu
    RUST_DEFAULT_LINKER := riscv64-linux-gnu-gcc
  else ifeq ($(ARCH), x86_64)
    RUST_TARGET := x86_64-unknown-linux-gnu
    RUST_DEFAULT_LINKER := x86_64-linux-gnu-gcc
  else ifeq ($(ARCH), loongarch)
    RUST_TARGET := loongarch64-unknown-linux-gnu
    RUST_DEFAULT_LINKER := loongarch64-linux-gnu-gcc
  endif
  RUST_CRT_STATIC :=
  RUST_FEATURES := --features gpu
else
  ifeq ($(ARCH), arm64)
    RUST_TARGET := aarch64-unknown-linux-musl
  else ifeq ($(ARCH), riscv)
    RUST_TARGET := riscv64gc-unknown-linux-musl
  else ifeq ($(ARCH), x86_64)
    RUST_TARGET := x86_64-unknown-linux-musl
  else ifeq ($(ARCH), loongarch)
    RUST_TARGET := loongarch64-unknown-linux-musl
  endif
  RUST_DEFAULT_LINKER :=
  RUST_CRT_STATIC := -C target-feature=+crt-static
  RUST_FEATURES :=
endif

RUST_LIBDRM_FLAGS := $(if $(RUST_LIBDRM_DIR),-L $(RUST_LIBDRM_DIR),)

.PHONY: all help env tools tools-rust driver clean tftp check-kdir check-config-change

OUTPUT_DIR ?= output
TFTP_DIR ?= ~/tftp

BUILD_VARS_STRING := arch=$(ARCH)-log=$(LOG)-debug=$(DEBUG)-virtio_gpu=$(VIRTIO_GPU)-virtio_scmi=$(VIRTIO_SCMI)-libc=$(LIBC)-rust=$(USE_RUST_TOOL)-kdir=$(KDIR)
BUILD_CONFIG_FILE := $(OUTPUT_DIR)/.build_config

all: check-config-change tools driver
	@echo "Build successful. Storing current configuration."
	@echo "$(BUILD_VARS_STRING)" > $(BUILD_CONFIG_FILE)

help:
	@echo "Compilation targets:"
	@echo "  all          - Build tools and drivers (default)"
	@echo "  tools        - Build command-line tools (C by default; set USE_RUST_TOOL=y for Rust)"
	@echo "  tools-rust   - Build Rust hvisor-rs binary into $(OUTPUT_DIR)/hvisor"
	@echo "                 (musl static by default, glibc dynamic when VIRTIO_GPU=y)"
	@echo "  driver       - Build kernel modules"
	@echo "  clean        - Clean build artifacts"
	@echo ""
	@echo "Environment variables:"
	@echo "  ARCH=arm64|riscv|loongarch|x86_64   Target architecture (required)"
	@echo "  LOG=LEVEL                    Log level: LOG_DEBUG LOG_INFO LOG_WARNING LOG_ERR LOG_CRIT (default: LOG_INFO)"
	@echo "  KDIR=path                    Linux kernel source path (required)"
	@echo "  VIRTIO_GPU=y|n               Enable GPU support (default: n)"
	@echo "  VIRTIO_SCMI=y|n              Enable SCMI support (default: n)"
	@echo "  RUST_LIBDRM_DIR=path        Gnu target directory containing libdrm.so"

env:
	git submodule update --init --recursive

check-kdir:
ifeq ($(KDIR),)
	$(error Linux kernel directory is not set. Please set environment variable 'KDIR')
endif

check-config-change:
	@mkdir -p $(OUTPUT_DIR)
	@if [ -f "$(BUILD_CONFIG_FILE)" ] && [ "$$(cat $(BUILD_CONFIG_FILE))" != "$(BUILD_VARS_STRING)" ]; then \
		echo "Build options changed. Forcing 'clean'."; \
		$(MAKE) clean; \
	fi

tools-rust:
	@if [ -z "$(RUST_TARGET)" ]; then echo "Unsupported ARCH=$(ARCH) for Rust build" >&2; exit 1; fi
	@set -e; \
	linker="$(RUST_LINKER)"; \
	if [ -z "$$linker" ]; then \
		if [ -n "$(RUST_DEFAULT_LINKER)" ]; then \
			linker="$(RUST_DEFAULT_LINKER)"; \
		else \
			sysroot=$$(rustc --print sysroot); \
			host=$$(rustc -vV | sed -n 's/^host: //p'); \
			linker="$$sysroot/lib/rustlib/$$host/bin/rust-lld"; \
		fi; \
	fi; \
	RUSTFLAGS="-C linker=$$linker $(RUST_CRT_STATIC) $(RUST_LIBDRM_FLAGS)" \
		cargo build --manifest-path ../Cargo.toml --release --target $(RUST_TARGET) -p hvisor-tool --bin hvisor-rs $(RUST_FEATURES)
	@mkdir -p $(OUTPUT_DIR)
	cp ../target/$(RUST_TARGET)/release/hvisor-rs $(OUTPUT_DIR)/hvisor

tools: env check-config-change
ifeq ($(USE_RUST_TOOL), y)
	$(MAKE) tools-rust
else
	$(MAKE) -C linux tools
	@mkdir -p $(OUTPUT_DIR)
	cp linux/tool/hvisor $(OUTPUT_DIR)
endif

driver: env check-kdir check-config-change
	$(MAKE) -C linux driver
	@mkdir -p $(OUTPUT_DIR)
	cp linux/driver/hvisor.ko $(OUTPUT_DIR)

tftp:
	@mkdir -p $(OUTPUT_DIR)
	@if [ -n "$(wildcard $(OUTPUT_DIR)/*)" ]; then \
		cp $(OUTPUT_DIR)/* $(TFTP_DIR); \
		echo "Copied files to $(TFTP_DIR):"; \
		ls -1 $(OUTPUT_DIR); \
	else \
		echo "No files found in $(OUTPUT_DIR), skipping copy."; \
	fi

clean: check-kdir
	@echo "Cleaning sub-projects and output directory..."
	@$(MAKE) -C linux clean
	@rm -rf $(OUTPUT_DIR)

fmt:
ifeq ($(shell which clang-format),)
	$(error clang-format is not installed. Please install it.)
endif
	find ./common/ ./linux/ -name "*.c" ! -name "*.mod.c" -o -name "*.h" | xargs clang-format -i
