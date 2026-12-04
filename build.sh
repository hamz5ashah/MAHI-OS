#!/usr/bin/env bash
# ==============================================================================
# ماہی (mahi.iso) — Production Debian live-build x86_64 ISO Builder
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
ISO_OUTPUT="${ISO_OUTPUT:-${PROJECT_ROOT}/mahi.iso}"
CLEAN_BEFORE_BUILD="${CLEAN_BEFORE_BUILD:-1}"

# Logging setup — every build step gets both a master log and per-step logs
TIMESTAMP="$(date +%Y%m%d-%H%M%S)"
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
        log_err "build.sh must be run as root (e.g. sudo ./build.sh)."
        exit 1
    fi

    local required_cmds=(lb debootstrap mksquashfs xorriso ffmpeg python3)
    local missing=()
    for cmd in "${required_cmds[@]}"; do
        if ! command -v "${cmd}" >/dev/null 2>&1; then
            missing+=("${cmd}")
        fi
    done

    if [[ ${#missing[@]} -gt 0 ]]; then
        log_err "Missing required host build packages for commands: ${missing[*]}"
        echo "Install them on Debian 12/13 (or a Debian WSL2 distro) with:"
        echo "  sudo apt-get update && sudo apt-get install -y live-build debootstrap squashfs-tools xorriso isolinux syslinux-common grub-pc-bin grub-efi-amd64-bin mtools dosfstools ffmpeg pngquant python3 python3-pil"
        exit 1
    fi

    if ! command -v pngquant >/dev/null 2>&1; then
        log_warn "pngquant not found — Plymouth frames will remain uncompressed PNGs (install pngquant to reduce initramfs size)."
    fi

    # Sanity-check that this host's live-build actually understands the lb
    # config flags configure_live_build() relies on (--bootloaders plural,
    # --image-name, --updates). Ubuntu's live-build package (e.g. 22.04
    # "jammy", shipped as 3.0~a57-...) predates all three, so lb config would
    # otherwise fail deep inside the build with a far less obvious error.
    # Advisory only: if this probe is inconclusive for any reason we warn and
    # continue rather than block a host where the real call would succeed.
    local lb_help
    lb_help="$(lb config --help 2>&1 || true)"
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

    # Ensure execute bits on hooks and scripts
    chmod +x "${PROJECT_ROOT}/scripts/"*.sh "${PROJECT_ROOT}/scripts/"*.py 2>/dev/null || true
    chmod +x "${PROJECT_ROOT}/config/hooks/live/"*.hook.chroot 2>/dev/null || true
    chmod +x "${PROJECT_ROOT}/config/includes.chroot/usr/local/bin/"* 2>/dev/null || true
    chmod +x "${PROJECT_ROOT}/config/includes.chroot/opt/mahi-assistant/"*.py 2>/dev/null || true
    log_ok "Preflight checks and executable permissions verified."
}

prepare_assets() {
    mkdir -p "${PROJECT_ROOT}/assets"
    mkdir -p "${PROJECT_ROOT}/config/includes.chroot/usr/share/pixmaps/mahi"
    mkdir -p "${PROJECT_ROOT}/config/includes.chroot/usr/share/backgrounds/mahi"
    mkdir -p "${PROJECT_ROOT}/config/includes.chroot/usr/share/icons/hicolor/256x256/apps"
    mkdir -p "${PROJECT_ROOT}/config/bootloaders/grub-pc/theme"
    mkdir -p "${PROJECT_ROOT}/config/bootloaders/grub-efi/theme"

    # Generate abyssal teal & cyan default PNGs if user has not dropped in custom assets yet
    if [[ ! -f "${PROJECT_ROOT}/assets/mahi-logo.png" || ! -f "${PROJECT_ROOT}/assets/mahi-wallpaper.png" ]]; then
        log_warn "One or more PNG assets missing in assets/. Running procedural generator for missing files..."
        python3 "${PROJECT_ROOT}/scripts/generate-default-assets.py" --assets-dir "${PROJECT_ROOT}/assets"
    fi

    # Optional dedicated small-icon art (clean mark, no wordmark) for contexts where a
    # logo+wordmark lockup would be illegible: XDG notification icon, GRUB's 128x128
    # boot-menu icon. Falls back to mahi-logo.png when the user hasn't dropped one in.
    icon_src="${PROJECT_ROOT}/assets/mahi-logo.png"
    if [[ -f "${PROJECT_ROOT}/assets/mahi-icon.png" ]]; then
        icon_src="${PROJECT_ROOT}/assets/mahi-icon.png"
    fi

    # Optional dedicated login/boot backdrop, distinct from the XFCE desktop wallpaper,
    # for LightDM's greeter and GRUB's full-screen background. Falls back to
    # mahi-wallpaper.png when the user hasn't dropped one in.
    login_src="${PROJECT_ROOT}/assets/mahi-wallpaper.png"
    if [[ -f "${PROJECT_ROOT}/assets/mahi-login.png" ]]; then
        login_src="${PROJECT_ROOT}/assets/mahi-login.png"
    fi

    # Inject mahi-logo.png into LightDM avatar/.face, XFCE Whisker Menu, and fastfetch
    # (wordmark reads fine at the sizes these are shown)
    cp -f "${PROJECT_ROOT}/assets/mahi-logo.png" \
        "${PROJECT_ROOT}/config/includes.chroot/usr/share/pixmaps/mahi/mahi-logo.png"

    # Inject the small-icon source into the XDG icon theme and GRUB's boot-menu icon
    cp -f "${icon_src}" \
        "${PROJECT_ROOT}/config/includes.chroot/usr/share/icons/hicolor/256x256/apps/mahi-logo.png"
    cp -f "${icon_src}" \
        "${PROJECT_ROOT}/config/bootloaders/grub-pc/theme/mahi-logo.png"
    cp -f "${icon_src}" \
        "${PROJECT_ROOT}/config/bootloaders/grub-efi/theme/mahi-logo.png"

    # Inject mahi-wallpaper.png into the XFCE4 desktop background (all workspaces)
    cp -f "${PROJECT_ROOT}/assets/mahi-wallpaper.png" \
        "${PROJECT_ROOT}/config/includes.chroot/usr/share/backgrounds/mahi/mahi-wallpaper.png"

    # Inject the login/boot backdrop into LightDM's greeter background and GRUB's
    # full-screen background
    cp -f "${login_src}" \
        "${PROJECT_ROOT}/config/includes.chroot/usr/share/backgrounds/mahi/mahi-login.png"
    cp -f "${login_src}" \
        "${PROJECT_ROOT}/config/bootloaders/grub-pc/theme/background.png"
    cp -f "${login_src}" \
        "${PROJECT_ROOT}/config/bootloaders/grub-efi/theme/background.png"

    # Keep GRUB EFI theme synced with GRUB PC theme
    cp -f "${PROJECT_ROOT}/config/bootloaders/grub-pc/theme/theme.txt" \
        "${PROJECT_ROOT}/config/bootloaders/grub-efi/theme/theme.txt"

    # Optional local drop-in for Burp Suite Professional JAR
    if [[ -f "${PROJECT_ROOT}/assets/burpsuite_pro.jar" ]]; then
        mkdir -p "${PROJECT_ROOT}/config/includes.chroot/opt/burpsuite-pro"
        cp -f "${PROJECT_ROOT}/assets/burpsuite_pro.jar" \
            "${PROJECT_ROOT}/config/includes.chroot/opt/burpsuite-pro/burpsuite_pro.jar"
        log_ok "Bundled local drop-in assets/burpsuite_pro.jar into chroot."
    else
        log_warn "assets/burpsuite_pro.jar not found; chroot hook will attempt official PortSwigger download or install launcher scaffolding."
    fi

    log_ok "Brand assets staged into chroot and bootloaders."
}

configure_live_build() {
    if [[ "${CLEAN_BEFORE_BUILD}" == "1" ]]; then
        lb clean --purge || true
    fi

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
        --iso-application "ماہی" \
        --iso-publisher "ماہی" \
        --iso-volume "MAHI_LIVE" \
        --image-name "mahi" \
        --bootappend-live "boot=live components hostname=mahi username=mahi locales=en_US.UTF-8 keyboard-layouts=us quiet splash systemd.unit=graphical.target" \
        --apt-recommends true \
        --apt-indices true \
        --firmware-binary true \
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

finalize_iso() {
    local built_iso=""
    for candidate in "${PROJECT_ROOT}/mahi-amd64.hybrid.iso" \
                     "${PROJECT_ROOT}/live-image-amd64.hybrid.iso" \
                     "${PROJECT_ROOT}/binary.hybrid.iso" \
                     "${PROJECT_ROOT}"/*.hybrid.iso; do
        if [[ -f "${candidate}" ]]; then
            built_iso="${candidate}"
            break
        fi
    done

    if [[ -z "${built_iso}" || ! -f "${built_iso}" ]]; then
        log_err "Expected hybrid ISO not found after lb build!"
        ls -la "${PROJECT_ROOT}"
        exit 1
    fi

    mv -f "${built_iso}" "${ISO_OUTPUT}"
    sha256sum "${ISO_OUTPUT}" > "${ISO_OUTPUT}.sha256"

    local iso_size
    iso_size="$(du -h "${ISO_OUTPUT}" | awk '{print $1}')"
    cat > "${LOG_DIR}/build-summary.txt" <<EOF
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
    log_ok "Summary : ${LOG_DIR}/build-summary.txt"
    log_ok "Test GUI: ./run-qemu.sh"
    log_ok "Test CLI: ./run-qemu.sh --cli"
    log_ok "=============================================================="
}

main() {
    banner
    run_step "01-preflight" preflight_checks
    run_step "02-assets" prepare_assets
    run_step "03-plymouth-video" bash "${PROJECT_ROOT}/scripts/build-plymouth-from-video.sh"
    run_step "04-lb-config" configure_live_build
    run_step "05-lb-build" lb build
    run_step "06-finalize" finalize_iso
}

main "$@"
