#!/usr/bin/env bash
# ==============================================================================
# ماہی — 8-Second Video-to-Plymouth Boot Animation Compiler
# Default initrd-safe profile: 12 FPS, 640x360, 128-color indexed palette via
# ffmpeg palettegen/paletteuse (no pngquant required; <=10 MiB initrd budget).
# Override with PLYMOUTH_FPS / PLYMOUTH_WIDTH / PLYMOUTH_HEIGHT / PLYMOUTH_COLORS.
# ==============================================================================
set -Eeuo pipefail

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ASSET_VIDEO="${PROJECT_ROOT}/assets/boot-animation.mp4"
THEME_NAME="mahi-boot"
THEME_DIR="${MAHI_CONFIG_DIR:-${PROJECT_ROOT}/config}/includes.chroot/usr/share/plymouth/themes/${THEME_NAME}"
FRAMES_DIR="${THEME_DIR}/frames"
FPS="${PLYMOUTH_FPS:-12}"
DURATION="${PLYMOUTH_DURATION:-8}"
WIDTH="${PLYMOUTH_WIDTH:-640}"
HEIGHT="${PLYMOUTH_HEIGHT:-360}"
MAX_COLORS="${PLYMOUTH_COLORS:-128}"
SIZE_BUDGET_MIB="${PLYMOUTH_MAX_MIB:-10}"
BG_HEX="030e14"

mkdir -p "${FRAMES_DIR}"
rm -f "${FRAMES_DIR}"/frame_*.png

echo "[Plymouth] Target theme directory: ${THEME_DIR}"
echo "[Plymouth] Profile: ${WIDTH}x${HEIGHT} @ ${FPS} FPS, ${MAX_COLORS}-color palette (budget <= ${SIZE_BUDGET_MIB} MiB)"

generate_procedural_fallback_video() {
    local target_mp4="$1"
    echo "[Plymouth] Generating procedural ${DURATION}s ethereal cyan silhouette fallback video..."
    # Pure ffmpeg lavfi procedural cyan radial wave + luminous ring on #030e14 abyssal teal
    ffmpeg -y -hide_banner -loglevel error \
        -f lavfi -i "color=c=0x${BG_HEX}:s=${WIDTH}x${HEIGHT}:r=${FPS}:d=${DURATION}" \
        -vf "geq=\
r='clip(3 + 88*exp(-pow((hypot(X-W/2,Y-H/2)-(110+45*sin(T*2.2)))/26,2)) + 25*exp(-pow(hypot(X-W/2,Y-H/2)/190,2))*(0.6+0.4*sin(T*3.14)), 0, 255)':\
g='clip(14 + 212*exp(-pow((hypot(X-W/2,Y-H/2)-(110+45*sin(T*2.2)))/26,2)) + 85*exp(-pow(hypot(X-W/2,Y-H/2)/190,2))*(0.6+0.4*sin(T*3.14)), 0, 255)':\
b='clip(20 + 235*exp(-pow((hypot(X-W/2,Y-H/2)-(110+45*sin(T*2.2)))/26,2)) + 115*exp(-pow(hypot(X-W/2,Y-H/2)/190,2))*(0.6+0.4*sin(T*3.14)), 0, 255)',\
fade=t=in:st=0:d=0.8:color=0x${BG_HEX},fade=t=out:st=7.3:d=0.7:color=0x${BG_HEX}" \
        -c:v libx264 -pix_fmt yuv420p -t "${DURATION}" "${target_mp4}"
}

VIDEO_SOURCE="${ASSET_VIDEO}"
TEMP_FALLBACK=""
if [[ ! -f "${ASSET_VIDEO}" ]]; then
    echo "[Plymouth] assets/boot-animation.mp4 not found — synthesizing procedural fallback."
    TEMP_FALLBACK="$(mktemp --suffix=.mp4)"
    trap 'rm -f "${TEMP_FALLBACK}"' EXIT
    generate_procedural_fallback_video "${TEMP_FALLBACK}"
    VIDEO_SOURCE="${TEMP_FALLBACK}"
else
    echo "[Plymouth] Using drop-in video: ${ASSET_VIDEO}"
fi

# Extract indexed-palette PNG frames using ffmpeg's built-in palettegen/paletteuse
# (eliminates hard dependence on pngquant/Pillow and keeps initrd compact).
echo "[Plymouth] Extracting ${FPS} FPS frames (${WIDTH}x${HEIGHT}, ${MAX_COLORS}-color palette) via ffmpeg..."
ffmpeg -y -hide_banner -loglevel warning \
    -i "${VIDEO_SOURCE}" \
    -t "${DURATION}" \
    -vf "fps=${FPS},scale=${WIDTH}:${HEIGHT}:force_original_aspect_ratio=decrease:flags=lanczos,pad=${WIDTH}:${HEIGHT}:(ow-iw)/2:(oh-ih)/2:color=0x${BG_HEX},split[s0][s1];[s0]palettegen=max_colors=${MAX_COLORS}:stats_mode=diff[p];[s1][p]paletteuse=dither=none" \
    -compression_level 9 \
    -start_number 1 \
    "${FRAMES_DIR}/frame_%04d.png"

FRAME_COUNT="$(find "${FRAMES_DIR}" -maxdepth 1 -name 'frame_*.png' | wc -l | tr -d ' ')"
if [[ "${FRAME_COUNT}" -lt 1 ]]; then
    echo "[Plymouth] ERROR: Zero PNG frames were extracted!"
    exit 1
fi

TOTAL_BYTES="$(du -sb "${FRAMES_DIR}" | awk '{print $1}')"
TOTAL_MIB=$(( (TOTAL_BYTES + 1048575) / 1048576 ))
echo "[Plymouth] Extracted ${FRAME_COUNT} indexed PNG frames. Total size: $(du -sh "${FRAMES_DIR}" | awk '{print $1}') (${TOTAL_BYTES} bytes)."

if [[ "${TOTAL_MIB}" -gt "${SIZE_BUDGET_MIB}" ]]; then
    echo "[Plymouth] WARNING: Frame directory (${TOTAL_MIB} MiB) exceeds initrd size budget (${SIZE_BUDGET_MIB} MiB)."
    echo "[Plymouth]          Consider lowering PLYMOUTH_WIDTH/PLYMOUTH_HEIGHT/PLYMOUTH_FPS or PLYMOUTH_COLORS."
fi

# Write mahi-boot.plymouth descriptor
cat > "${THEME_DIR}/${THEME_NAME}.plymouth" <<EOF
[Plymouth Theme]
Name=ماہی Boot Animation
Description=Ethereal abyssal teal and luminous ice-cyan 8-second boot animation for ماہی
ModuleName=script

[script]
ImageDir=/usr/share/plymouth/themes/${THEME_NAME}
ScriptFile=/usr/share/plymouth/themes/${THEME_NAME}/${THEME_NAME}.script
EOF

cp "${PROJECT_ROOT}/assets/mahi-logo.png" "${THEME_DIR}/logo.png"
sed -e "s/@COUNT@/${FRAME_COUNT}/g" -e "s/@FPS@/${FPS}/g" \
    "${PROJECT_ROOT}/scripts/mahi-boot.script.in" > "${THEME_DIR}/${THEME_NAME}.script"
echo "[Plymouth] Compiled ${FRAME_COUNT} frames and static logo."
