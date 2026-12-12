#!/usr/bin/env bash
# Prepare one independent live-build configuration without touching the checkout.
set -Eeuo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
edition="${1:?expected live or installer}"
out="${2:?expected an empty build directory}/config"
case "$edition" in live|installer) ;; *) echo "Unknown edition: $edition" >&2; exit 2 ;; esac
mkdir "$out"
cp -a "$root"/config/{bootloaders,hooks,includes.chroot,package-lists} "$out/"
grub="$out/bootloaders/grub-pc"
cp "$root/config/editions/$edition.cfg" "$grub/edition.cfg"
chroot="$out/includes.chroot"
bin="$chroot/usr/local/bin"
chmod +x "$out"/hooks/live/*.hook.chroot "$bin"/*

if [[ "$edition" == installer ]]; then
    cp "$root/config/editions/installer.list.chroot" "$out/package-lists/"
    # Only the GRUB installer entry is shipped on this media.
    rm -r "$out/bootloaders/isolinux"
    menu_width=162
    menu_top=46
    menu_help="Press Enter to open the installer"
else
    menu_width=372
    menu_top=38
    menu_help="Up / Down to select       Enter to start"
    rm "$out/hooks/live/0400-calamares-branding.hook.chroot" \
       "$chroot/etc/xdg/autostart/mahi-trust-calamares-icon.desktop" \
       "$bin/mahi-trust-calamares-icon"
fi

sed -i -e "s|@HALF_WIDTH@|$((menu_width / 2))|" -e "s|@WIDTH@|$menu_width|" \
    -e "s|@TOP@|$menu_top|" -e "s|@HELP@|$menu_help|" "$grub/theme/theme.txt"

assets="$root/assets"
logo="$assets/mahi-logo.png"
wallpaper="$assets/mahi-wallpaper.png"
icon="$assets/mahi-icon.png"
login="$assets/mahi-login.png"
[[ -f "$icon" ]] || icon="$logo"
[[ -f "$login" ]] || login="$wallpaper"
share="$chroot/usr/share"
install -Dm644 "$logo" "$share/pixmaps/mahi/mahi-logo.png"
install -Dm644 "$icon" "$share/icons/hicolor/256x256/apps/mahi-logo.png"
install -Dm644 "$wallpaper" "$share/backgrounds/mahi/mahi-wallpaper.png"
install -Dm644 "$login" "$share/backgrounds/mahi/mahi-login.png"

# GRUB has limited video memory. Use 8-bit RGB and size the mark to the theme.
python3 - "$logo" "$login" "$grub/theme" <<'PY'
from pathlib import Path
from sys import argv
from PIL import Image, ImageOps

theme = Path(argv[3])
with Image.open(argv[1]) as icon:
    ImageOps.contain(icon.convert("RGBA"), (128, 128), Image.Resampling.LANCZOS).save(theme / "mahi-logo.png")
with Image.open(argv[2]) as background:
    image = background.convert("RGB")
    image.thumbnail((1280, 800), Image.Resampling.LANCZOS)
    image.save(theme / "background.png")
# The GRUB styled box uses a stretchable center and a cyan selection indicator.
for part, color in (("w", "#62e5ff"), ("c", "#103943"), ("e", "#103943")):
    Image.new("RGB", (4, 4), color).save(theme / f"active_{part}.png")
PY
grub-mkfont -n MAHI -s 18 -r 0x20-0x7e -o "$grub/theme/mahi.pf2" \
    /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf
grub-script-check "$grub/grub.cfg"
grub-script-check "$grub/edition.cfg"
mkdir -p "$out/bootloaders/grub-efi"
cp -a "$grub/." "$out/bootloaders/grub-efi/"
