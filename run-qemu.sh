#!/usr/bin/env bash
# ==============================================================================
# ماہی (mahi-live.iso) — High-Performance QEMU/KVM Test Launcher (GUI & Pure CLI)
# Usage:
#   bash ./run-qemu.sh                  # Boot GUI Desktop mode (8GB RAM, KVM, VirtIO)
#   bash ./run-qemu.sh --cli            # Boot Pure CLI / Headless serial console
#   bash ./run-qemu.sh --uefi           # Boot via OVMF UEFI firmware
#   bash ./run-qemu.sh --persist usb.img # Attach persistent ext4 volume labeled 'persistence'
# ==============================================================================
set -Eeuo pipefail

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ISO_PATH="${PROJECT_ROOT}/mahi-live.iso"
RAM_MB="8192"
CPUS="$(nproc 2>/dev/null || echo 4)"
if [[ "${CPUS}" -gt 8 ]]; then
    CPUS="8"
fi
CLI_MODE=0
UEFI_MODE=0
PERSIST_IMG=""
SSH_FWD_PORT="2222"

usage() {
    cat <<'EOF'
Usage: bash ./run-qemu.sh [OPTIONS]

Options:
  --iso <path>       Path to mahi-live.iso (default: ./mahi-live.iso)
  --ram <MB>         Memory in MB (default: 8192)
  --cpus <N>         vCPU count (default: host cores, max 8)
  --cli              Pure headless serial console mode (-nographic) for CLI testing
  --uefi             Boot using OVMF UEFI firmware if installed
  --persist <file>   Attach raw/qcow2 disk image for USB persistence testing
  --ssh-port <port>  Host port forwarded to guest SSH port 22 (default: 2222)
  -h, --help         Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --iso) ISO_PATH="$2"; shift 2 ;;
        --ram) RAM_MB="$2"; shift 2 ;;
        --cpus) CPUS="$2"; shift 2 ;;
        --cli) CLI_MODE=1; shift ;;
        --uefi) UEFI_MODE=1; shift ;;
        --persist) PERSIST_IMG="$2"; shift 2 ;;
        --ssh-port) SSH_FWD_PORT="$2"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "Unknown option: $1"; usage; exit 1 ;;
    esac
done

if ! command -v qemu-system-x86_64 >/dev/null 2>&1; then
    echo "[ERROR] qemu-system-x86_64 is not installed."
    echo "Install with: sudo apt-get install -y qemu-system-x86 qemu-utils ovmf"
    exit 1
fi

if [[ ! -f "${ISO_PATH}" ]]; then
    echo "[ERROR] ISO not found at: ${ISO_PATH}"
    echo "Build it first with: sudo bash ./build.sh"
    exit 1
fi

QEMU_ARGS=(
    -name "ماہی Live OS"
    -machine type=q35
    -m "${RAM_MB}"
    -smp "${CPUS}"
    -cdrom "${ISO_PATH}"
    -boot order=d
    -device virtio-rng-pci
    -netdev "user,id=net0,hostfwd=tcp:127.0.0.1:${SSH_FWD_PORT}-:22"
    -device virtio-net-pci,netdev=net0
)

# Hardware KVM acceleration if available
if [[ -r /dev/kvm && -w /dev/kvm ]]; then
    QEMU_ARGS+=(-enable-kvm -cpu host)
    echo "[INFO] KVM hardware virtualization enabled (-cpu host)."
else
    QEMU_ARGS+=(-cpu max)
    echo "[WARN] /dev/kvm unavailable; falling back to TCG software emulation."
fi

# Optional UEFI firmware
if [[ "${UEFI_MODE}" -eq 1 ]]; then
    OVMF_CODE=""
    for candidate in /usr/share/OVMF/OVMF_CODE_4M.fd \
                     /usr/share/OVMF/OVMF_CODE.fd \
                     /usr/share/ovmf/OVMF.fd; do
        if [[ -f "${candidate}" ]]; then
            OVMF_CODE="${candidate}"
            break
        fi
    done
    if [[ -n "${OVMF_CODE}" ]]; then
        QEMU_ARGS+=(-drive "if=pflash,format=raw,readonly=on,file=${OVMF_CODE}")
        echo "[INFO] UEFI boot enabled via ${OVMF_CODE}."
    else
        echo "[WARN] OVMF firmware not found; install 'ovmf' package. Falling back to BIOS."
    fi
fi

# Optional persistence disk
if [[ -n "${PERSIST_IMG}" ]]; then
    QEMU_ARGS+=(-drive "file=${PERSIST_IMG},if=virtio,cache=writeback")
    echo "[INFO] Persistence volume attached: ${PERSIST_IMG}"
fi

# GUI vs Pure CLI / Headless mode
if [[ "${CLI_MODE}" -eq 1 ]]; then
    echo "========================================================================"
    echo "  Booting ماہی in PURE CLI / HEADLESS mode (serial console)"
    echo "  Select 'MAHI Live (Pure CLI / Headless)' in GRUB."
    echo "  To exit QEMU monitor: press Ctrl+A then X"
    echo "  SSH (once 'mahi-ssh on' is run): ssh -p ${SSH_FWD_PORT} mahi@127.0.0.1"
    echo "========================================================================"
    QEMU_ARGS+=(
        -nographic
        -serial mon:stdio
        -vga none
    )
else
    echo "========================================================================"
    echo "  Booting ماہی in GUI DESKTOP mode (${RAM_MB} MB RAM, ${CPUS} vCPUs)"
    echo "  Default credentials: user=mahi  pass=mahi"
    echo "  SSH (once 'mahi-ssh on' is run): ssh -p ${SSH_FWD_PORT} mahi@127.0.0.1"
    echo "========================================================================"
    QEMU_ARGS+=(
        -vga virtio
        -display gtk,grab-on-hover=on
        -device qemu-xhci
        -device usb-tablet
        -audiodev pa,id=snd0
        -device intel-hda
        -device hda-duplex,audiodev=snd0
    )
fi

exec qemu-system-x86_64 "${QEMU_ARGS[@]}"
