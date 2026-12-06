# Mahi OS Kernel — Stage 1 Build & Verification Makefile
#
# Primary commands (from repo root):
#   make -C kernel test   # Run host-side unit tests for pure logic (mahi-arch)
#   make -C kernel build  # Compile UEFI PE32+ kernel (x86_64-unknown-uefi)
#   make -C kernel qemu   # Build, boot in QEMU/OVMF, verify serial output & exit code
#   make -C kernel check  # Run both host unit tests and QEMU boot acceptance test
#   make -C kernel clean  # Remove build and Cargo target artifacts

export PATH := $(HOME)/.cargo/bin:$(PATH)

TARGET       := x86_64-unknown-uefi
PROFILE      ?= release
CARGO_FLAGS  := $(if $(filter release,$(PROFILE)),--release,)
EFI_BIN      := target/$(TARGET)/$(PROFILE)/mahi-kernel.efi
BUILD_DIR    := build
ESP_DIR      := $(BUILD_DIR)/esp
BOOT_EFI     := $(ESP_DIR)/EFI/BOOT/BOOTX64.EFI
ESP_IMG      := $(BUILD_DIR)/mahi-esp.img
ROOTFS_IMG   := $(BUILD_DIR)/mahi-rootfs.img
QEMU_TIMEOUT ?= 30

.PHONY: all build rootfs test qemu check clean

all: build

rootfs:
	python3 scripts/build-rootfs.py --out $(ROOTFS_IMG)

build: rootfs
	cargo build --manifest-path Cargo.toml -p mahi-kernel --target $(TARGET) $(CARGO_FLAGS)
	mkdir -p $(ESP_DIR)/EFI/BOOT
	cp $(EFI_BIN) $(BOOT_EFI)
	@if command -v mkfs.vfat >/dev/null 2>&1 && command -v mmd >/dev/null 2>&1 && command -v mcopy >/dev/null 2>&1; then \
		rm -f $(ESP_IMG); \
		truncate -s 36M $(ESP_IMG); \
		mkfs.vfat -F 32 -n MAHI_ESP $(ESP_IMG) >/dev/null; \
		mmd -i $(ESP_IMG) ::/EFI ::/EFI/BOOT; \
		mcopy -i $(ESP_IMG) $(BOOT_EFI) ::/EFI/BOOT/BOOTX64.EFI; \
	fi

test:
	cargo test --manifest-path Cargo.toml -p mahi-arch

qemu: build
	python3 scripts/run-qemu-test.py \
		--esp-img $(ESP_IMG) \
		--esp-dir $(ESP_DIR) \
		--rootfs-img $(ROOTFS_IMG) \
		--build-dir $(BUILD_DIR) \
		--timeout $(QEMU_TIMEOUT)

check: test qemu

clean:
	rm -rf $(BUILD_DIR) target
