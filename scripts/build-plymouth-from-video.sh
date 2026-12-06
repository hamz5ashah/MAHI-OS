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
THEME_DIR="${PROJECT_ROOT}/config/includes.chroot/usr/share/plymouth/themes/${THEME_NAME}"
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

# Determine ambient loop window (final ~1 second of frames)
LOOP_START=$(( FRAME_COUNT > FPS ? FRAME_COUNT - FPS : 1 ))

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

# Write mahi-boot.script Plymouth animation engine
cat > "${THEME_DIR}/${THEME_NAME}.script" <<EOF
// ============================================================================
// ماہی — Native Plymouth Video-Frame Boot Animation Script
// Plays ${FRAME_COUNT} frames at ${FPS} FPS (~${DURATION}s), loops final ambient frames
// while systemd completes initialization, and fades smoothly into LightDM.
// ============================================================================

Window.SetBackgroundTopColor(0.0117, 0.0549, 0.0784);    // #030e14
Window.SetBackgroundBottomColor(0.0117, 0.0549, 0.0784); // #030e14

TOTAL_FRAMES = ${FRAME_COUNT};
LOOP_START = ${LOOP_START};
TARGET_FPS = ${FPS};
// Plymouth refresh_callback runs at ~50Hz; advance animation smoothly at ${FPS}fps
TICKS_PER_FRAME = 50.0 / TARGET_FPS;

screen_w = Window.GetWidth();
screen_h = Window.GetHeight();

// Preload and scale all frames cleanly to viewport
frames = [];
for (i = 1; i <= TOTAL_FRAMES; i++) {
    padded = "";
    if (i < 10) padded = "000" + i;
    else if (i < 100) padded = "00" + i;
    else if (i < 1000) padded = "0" + i;
    else padded = "" + i;

    img = Image("frames/frame_" + padded + ".png");
    if (img) {
        scale_x = screen_w / img.GetWidth();
        scale_y = screen_h / img.GetHeight();
        scale = scale_x < scale_y ? scale_x : scale_y;
        new_w = Math.Int(img.GetWidth() * scale);
        new_h = Math.Int(img.GetHeight() * scale);
        frames[i] = img.Scale(new_w, new_h);
    }
}

video_sprite = Sprite();
if (frames[1]) {
    video_sprite.SetImage(frames[1]);
    video_sprite.SetX(Math.Int((screen_w - frames[1].GetWidth()) / 2));
    video_sprite.SetY(Math.Int((screen_h - frames[1].GetHeight()) / 2));
    video_sprite.SetZ(10);
    video_sprite.SetOpacity(1.0);
}

// Subtle ice-cyan status bar at bottom edge for boot messages / LUKS prompts
status_sprite = Sprite();
status_sprite.SetZ(25);
message_sprite = Sprite();
message_sprite.SetZ(30);

tick_accum = 0.0;
current_frame = 1;
quitting = 0;
fade_opacity = 1.0;

fun refresh_callback() {
    if (quitting == 1) {
        fade_opacity -= 0.06;
        if (fade_opacity < 0.0) fade_opacity = 0.0;
        video_sprite.SetOpacity(fade_opacity);
        return;
    }

    tick_accum += 1.0;
    if (tick_accum >= TICKS_PER_FRAME) {
        tick_accum -= TICKS_PER_FRAME;
        current_frame += 1;
        if (current_frame > TOTAL_FRAMES) {
            current_frame = LOOP_START;
        }
        if (frames[current_frame]) {
            video_sprite.SetImage(frames[current_frame]);
            video_sprite.SetX(Math.Int((screen_w - frames[current_frame].GetWidth()) / 2));
            video_sprite.SetY(Math.Int((screen_h - frames[current_frame].GetHeight()) / 2));
        }
    }
}

Plymouth.SetRefreshFunction(refresh_callback);

// Clean fade out into LightDM display manager
fun quit_callback() {
    quitting = 1;
}
Plymouth.SetQuitFunction(quit_callback);

// Display subtle cyan message if systemd emits an interactive prompt
fun message_callback(text) {
    if (text && text != "") {
        msg_img = Image.Text(text, 0.357, 0.886, 1.0, 1.0, "Noto Sans 12");
        message_sprite.SetImage(msg_img);
        message_sprite.SetX(Math.Int((screen_w - msg_img.GetWidth()) / 2));
        message_sprite.SetY(screen_h - 48);
    } else {
        message_sprite.SetOpacity(0);
    }
}
Plymouth.SetMessageFunction(message_callback);

// Password prompt handler (e.g. encrypted persistence partition)
fun display_password_callback(prompt, bullets) {
    bullet_str = "";
    for (i = 0; i < bullets; i++) {
        bullet_str += "•";
    }
    full_text = prompt + "  " + bullet_str;
    pwd_img = Image.Text(full_text, 0.357, 0.886, 1.0, 1.0, "Noto Sans 13");
    status_sprite.SetImage(pwd_img);
    status_sprite.SetX(Math.Int((screen_w - pwd_img.GetWidth()) / 2));
    status_sprite.SetY(screen_h - 86);
    status_sprite.SetOpacity(1.0);
}
Plymouth.SetDisplayPasswordFunction(display_password_callback);

fun display_normal_callback() {
    status_sprite.SetOpacity(0.0);
}
Plymouth.SetDisplayNormalFunction(display_normal_callback);
EOF

echo "[Plymouth] Generated ${THEME_NAME}.plymouth and ${THEME_NAME}.script (${FRAME_COUNT} frames, ambient loop from frame ${LOOP_START})."
