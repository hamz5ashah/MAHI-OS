#!/usr/bin/env bash
# ==============================================================================
# ماہی Live and Installer — Production Debian live-build x86_64 ISO Builder
# Dual GUI (XFCE4) + Pure CLI (Headless) | Tri-Lingual (EN / اردو / Roman Urdu)
# ==============================================================================
set -Eeuo pipefail

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "${PROJECT_ROOT}"

# Configuration (override via environment variables if desired)
DEBIAN_DIST="${DEBIAN_DIST:-bookworm}"
DEBIAN_ARCH="${DEBIAN_ARCH:-amd64}"
DEBIAN_MIRROR="${DEBIAN_MIRROR:-http://deb.debian.org/debian/}"
DEBIAN_SECURITY_MIRROR="${DEBIAN_SECURITY_MIRROR:-http://security.debian.org/debian-security/}"
if (( $# > 1 )); then echo "Usage: bash build.sh [all|live|installer]" >&2; exit 2; fi
EDITION="${1:-all}"
case "$EDITION" in
    all)
        if [[ -n "${ISO_OUTPUT:-}" ]]; then
            echo "Use ISO_OUTPUT with one edition at a time." >&2
            exit 2
        fi
        bash "$PROJECT_ROOT/build.sh" live
        exec bash "$PROJECT_ROOT/build.sh" installer
        ;;
    live|installer) ;;
    -h|--help) echo "Usage: bash build.sh [all|live|installer]"; exit 0 ;;
    *) echo "Unknown edition: $EDITION (expected all, live or installer)" >&2; exit 2 ;;
esac
ISO_OUTPUT="$(realpath -m "${ISO_OUTPUT:-$PROJECT_ROOT/mahi-$EDITION.iso}")"

# Logging setup — every build step gets both a master log and per-step logs
TIMESTAMP="$EDITION-$(date +%Y%m%d-%H%M%S)"
LOG_DIR="${PROJECT_ROOT}/logs"
mkdir -p "${LOG_DIR}"
MASTER_LOG="${LOG_DIR}/build-${TIMESTAMP}.log"
LATEST_LOG_LINK="${LOG_DIR}/latest.log"
ln -sfn "$(basename "${MASTER_LOG}")" "${LATEST_LOG_LINK}"

# Tee all stdout/stderr to the master log while preserving live console output
exec > >(tee -a "${MASTER_LOG}") 2>&1

CYAN='\033[1;36m'
GREEN='\033[1;32m'
YELLOW='\033[1;33m'
RED='\033[1;31m'
RESET='\033[0m'

log_step() {
    echo -e "\n${CYAN}[$(date +%H:%M:%S)] ===> $* ===${RESET}"
}

log_ok() {
    echo -e "${GREEN}[$(date +%H:%M:%S)] [OK] $*${RESET}"
}

log_warn() {
    echo -e "${YELLOW}[$(date +%H:%M:%S)] [WARN] $*${RESET}"
}

log_err() {
    echo -e "${RED}[$(date +%H:%M:%S)] [ERROR] $*${RESET}"
}

on_error() {
    local exit_code=$?
    local line_no=$1
    local failed_cmd=$2
    log_err "Build failed at line ${line_no} (exit code ${exit_code}): ${failed_cmd}"
    log_err "Full debug log saved at: ${MASTER_LOG}"
    log_err "Inspect per-step logs in: ${LOG_DIR}/step-*.log"
    exit "${exit_code}"
}
trap 'on_error "${LINENO}" "${BASH_COMMAND}"' ERR

run_step() {
    local step_name="$1"
    shift
    local step_log="${LOG_DIR}/step-${step_name}-${TIMESTAMP}.log"
    log_step "STEP: ${step_name}"
    echo "[CMD] $*" | tee -a "${step_log}"
    local start_ts
    start_ts="$(date +%s)"
    "$@" 2>&1 | tee -a "${step_log}"
    local status="${PIPESTATUS[0]}"
    local end_ts
    end_ts="$(date +%s)"
    local elapsed=$((end_ts - start_ts))
    if [[ "${status}" -ne 0 ]]; then
        log_err "Step '${step_name}' failed after ${elapsed}s (log: ${step_log})"
        return "${status}"
    fi
    log_ok "Step '${step_name}' completed in ${elapsed}s (log: ${step_log})"
}

banner() {
    echo -e "${CYAN}"
    cat <<'EOF'
  ███╗   ███╗ █████╗ ██╗  ██╗██╗
  ████╗ ████║██╔══██╗██║  ██║██║    ماہی — Linux x86_64 ISO Builder
  ██╔████╔██║███████║███████║██║    Dual GUI (XFCE4) + Pure CLI
  ██║╚██╔╝██║██╔══██║██╔══██║██║    English | اردو | Roman Urdu
  ██║ ╚═╝ ██║██║  ██║██║  ██║██║    Debian live-build Pipeline
  ╚═╝     ╚═╝╚═╝  ╚═╝╚═╝  ╚═╝╚═╝
EOF
    echo -e "${RESET}"
    echo "  Project Root : ${PROJECT_ROOT}"
    echo "  Distribution : Debian ${DEBIAN_DIST} (${DEBIAN_ARCH})"
    echo "  Output ISO   : ${ISO_OUTPUT}"
    echo "  Master Log   : ${MASTER_LOG}"
    echo ""
}

preflight_checks() {
    if [[ "${EUID}" -ne 0 ]]; then
        log_err "build.sh must be run as root (e.g. sudo bash ./build.sh)."
        exit 1
    fi

    local required_cmds=(lb debootstrap mksquashfs xorriso ffmpeg python3 grub-mkfont grub-script-check lsinitramfs)
    local missing=()
    for cmd in "${required_cmds[@]}"; do
        if ! command -v "${cmd}" >/dev/null 2>&1; then
            missing+=("${cmd}")
        fi
    done

    if [[ ${#missing[@]} -gt 0 ]]; then
        log_err "Missing required host build packages for commands: ${missing[*]}"
        echo "Install them on Debian 12/13 (or a Debian WSL2 distro) with:"
        echo "  sudo apt-get update && sudo apt-get install -y live-build debootstrap squashfs-tools xorriso isolinux syslinux-common grub-pc-bin grub-efi-amd64-bin mtools dosfstools ffmpeg python3 python3-pil fonts-dejavu-core initramfs-tools-core zstd"
        exit 1
    fi

    # Sanity-check that this host's live-build actually understands the lb
    # config flags configure_live_build() relies on (--bootloaders plural,
    # --image-name, --updates). Ubuntu's live-build package (e.g. 22.04
    # "jammy", shipped as 3.0~a57-...) predates all three, so lb config would
    # otherwise fail deep inside the build with a far less obvious error.
    # Advisory only: if this probe is inconclusive for any reason we warn and
    # continue rather than block a host where the real call would succeed.
    local lb_help
    lb_help="$(lb config --usage 2>&1 || true)"
    local lb_missing=()
    for flag in "--bootloaders" "--image-name" "--updates"; do
        if ! grep -q -- "${flag}" <<<"${lb_help}"; then
            lb_missing+=("${flag}")
        fi
    done
    if [[ ${#lb_missing[@]} -gt 0 ]]; then
        log_warn "This host's 'lb config' doesn't appear to support: ${lb_missing[*]}"
        log_warn "That usually means an Ubuntu-packaged live-build (too old for this project) rather than Debian's. See README-MAHI-OS.md prerequisites — use Debian 12/13 (bare metal, VM, or a Debian WSL2 distro, not Ubuntu WSL2)."
    fi

    # Check free disk space (require at least 18 GB)
    local avail_kb
    avail_kb="$(df -Pk "${PROJECT_ROOT}" | awk 'NR==2 {print $4}')"
    local avail_gb=$((avail_kb / 1024 / 1024))
    echo "Available disk space: ${avail_gb} GB"
    if [[ "${avail_gb}" -lt 15 ]]; then
        log_warn "Less than 15 GB free (${avail_gb} GB). Debian live-build typically needs 18-25 GB."
    fi

    log_ok "Preflight checks passed."
}

prepare_assets() {
    if [[ ! -f "$PROJECT_ROOT/assets/mahi-logo.png" || ! -f "$PROJECT_ROOT/assets/mahi-wallpaper.png" ]]; then
        python3 "$PROJECT_ROOT/scripts/generate-default-assets.py" --assets-dir "$PROJECT_ROOT/assets"
    fi
    bash "$PROJECT_ROOT/scripts/stage-edition.sh" "$EDITION" "$WORK_DIR"
    rm -f "${MAHI_CONFIG_DIR}/includes.chroot/opt/burpsuite-pro/"*.jar
}

configure_live_build() {
    # Debian live-build configuration for x86_64 BIOS + UEFI hybrid bootable ISO
    lb config noauto \
        --mode debian \
        --distribution "${DEBIAN_DIST}" \
        --architectures "${DEBIAN_ARCH}" \
        --linux-flavours amd64 \
        --archive-areas "main contrib non-free non-free-firmware" \
        --mirror-bootstrap "${DEBIAN_MIRROR}" \
        --mirror-chroot "${DEBIAN_MIRROR}" \
        --mirror-chroot-security "${DEBIAN_SECURITY_MIRROR}" \
        --mirror-binary "${DEBIAN_MIRROR}" \
        --mirror-binary-security "${DEBIAN_SECURITY_MIRROR}" \
        --binary-images iso-hybrid \
        --bootloaders "grub-pc,grub-efi" \
        --debian-installer none \
        --iso-application "Mahi" \
        --iso-publisher "Mahi" \
        --iso-volume "MAHI_${EDITION^^}" \
        --image-name "mahi" \
        --bootappend-live "boot=live components hostname=mahi username=mahi locales=en_US.UTF-8 keyboard-layouts=us quiet splash systemd.unit=graphical.target" \
        --apt-recommends true \
        --apt-indices false \
        --firmware-binary false \
        --firmware-chroot true \
        --updates true \
        --security true \
        --backports false \
        --memtest none \
        --win32-loader false \
        --checksums sha256 \
        --compression xz \
        --verbose \
        --debug
}

verify_media() {
    local initrd frame asset theme=usr/share/plymouth/themes/mahi-boot
    local -a initrds=(binary/live/initrd.img-*)
    for initrd in "${initrds[@]}"; do
        lsinitramfs "$initrd" | sed 's|^\./||' > initrd-files.txt
        grep -Fxq "$theme/mahi-boot.script" initrd-files.txt
        grep -Fxq "$theme/logo.png" initrd-files.txt
        grep -Eq '/plymouth/script.so$' initrd-files.txt
        # Verify every generated frame survived live-build's final initrd rebuild.
        for frame in "config/includes.chroot/$theme"/frames/frame_*.png; do
            grep -Fxq "${frame#config/includes.chroot/}" initrd-files.txt
        done
    done
    local grub=binary/boot/grub
    for asset in theme.txt mahi-logo.png mahi.pf2 background.png active_c.png active_w.png active_e.png; do
        test -s "$grub/theme/$asset"
    done
    grep -Fq 'source /boot/grub/edition.cfg' "$grub/grub.cfg"
    if grep -Eq '@(KERNEL|INITRD)_LIVE@' "$grub/edition.cfg"; then
        log_err "Unresolved boot paths"
        return 1
    fi
    if [[ "$EDITION" == installer ]]; then
        grep -Fq 'mahi.installer=1' "$grub/edition.cfg"
        test -x chroot/usr/bin/install-debian
        test -s chroot/home/mahi/.config/autostart/mahi-installer.desktop
        grep -Fxq 'username: mahi' chroot/etc/calamares/modules/removeuser.conf
        grep -Eq '^[[:space:]]*-[[:space:]]+removeuser[[:space:]]*$' chroot/etc/calamares/settings.conf
        grep -Fxq 'userShell: /usr/bin/zsh' chroot/etc/calamares/modules/users.conf
        grep -Fxq 'plymouth_theme: mahi-boot' chroot/etc/calamares/modules/plymouthcfg.conf
        test -x chroot/usr/local/bin/mahi-trust-calamares-icon
        test -s chroot/etc/xdg/autostart/mahi-trust-calamares-icon.desktop
        test ! -e chroot/etc/skel/.config/autostart/mahi-installer.desktop
    else
        grep -Fq 'MAHI Live' "$grub/edition.cfg"
        test ! -e chroot/usr/bin/install-debian
        test ! -e chroot/usr/bin/calamares
    fi
}

finalize_iso() {
    local built_iso=""
    for candidate in "mahi-amd64.hybrid.iso" \
                     "live-image-amd64.hybrid.iso" \
                     "binary.hybrid.iso" \
                     *.hybrid.iso; do
        if [[ -f "${candidate}" ]]; then
            built_iso="${candidate}"
            break
        fi
    done

    if [[ -z "${built_iso}" || ! -f "${built_iso}" ]]; then
        log_err "Expected hybrid ISO not found after lb build!"
        ls -la "$WORK_DIR"
        exit 1
    fi

    mv -f "${built_iso}" "${ISO_OUTPUT}"
    (cd "$(dirname "${ISO_OUTPUT}")" && sha256sum "$(basename "${ISO_OUTPUT}")") > "${ISO_OUTPUT}.sha256"

    local iso_size
    iso_size="$(du -h "${ISO_OUTPUT}" | awk '{print $1}')"
    cat > "${LOG_DIR}/build-summary-$EDITION.txt" <<EOF
OS Name      : ماہی
ISO Path     : ${ISO_OUTPUT}
ISO Size     : ${iso_size}
SHA256       : $(cat "${ISO_OUTPUT}.sha256")
Distribution : Debian ${DEBIAN_DIST} (${DEBIAN_ARCH})
Built At     : $(date -Iseconds)
Master Log   : ${MASTER_LOG}
EOF

    log_ok "=============================================================="
    log_ok "ماہی ISO build complete!"
    log_ok "Output  : ${ISO_OUTPUT} (${iso_size})"
    log_ok "SHA256  : $(cat "${ISO_OUTPUT}.sha256")"
    log_ok "Summary : ${LOG_DIR}/build-summary-$EDITION.txt"
    log_ok "Test: bash ./run-qemu.sh --iso $ISO_OUTPUT"
    log_ok "=============================================================="
}

main() {
    banner
    run_step "01-preflight" preflight_checks
    mkdir -p "$PROJECT_ROOT/build"
    WORK_DIR="$(mktemp -d "$PROJECT_ROOT/build/$EDITION.XXXXXXXX")"
    export MAHI_CONFIG_DIR="$WORK_DIR/config"
    log_step "Building $EDITION in $WORK_DIR"
    cd "$WORK_DIR"
    run_step "02-assets" prepare_assets
    run_step "03-plymouth-video" bash "${PROJECT_ROOT}/scripts/build-plymouth-from-video.sh"
    run_step "04-lb-config" configure_live_build
    run_step "05-lb-build" lb build
    run_step "06-verify" verify_media
    run_step "07-finalize" finalize_iso
    if [[ "${KEEP_BUILD:-0}" != 1 ]]; then
        lb clean --purge
        cd "$PROJECT_ROOT"
        # Remove only the generated config and small files. Never recursively
        # delete a chroot that might still contain a mounted filesystem.
        rm -rf "$MAHI_CONFIG_DIR"
        rm -f "$WORK_DIR/initrd-files.txt"
        rmdir "$WORK_DIR" 2>/dev/null || true
    fi
}

main "$@"
