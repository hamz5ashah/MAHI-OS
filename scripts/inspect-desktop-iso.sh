#!/usr/bin/env bash
# Inspect the finished ISO without mounting it or running programs from it.
set -Eeuo pipefail
image="${1:?ISO path required}"
edition="${2:?live or installer required}"
case "$edition" in live|installer) ;; *) exit 2 ;; esac
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

xorriso -indev "$image" -report_el_torito plain > "$tmp/boot.txt"
grep -E 'El Torito boot img.*BIOS' "$tmp/boot.txt"
grep -E 'El Torito boot img.*UEFI' "$tmp/boot.txt"
xorriso -osirrox on -indev "$image" \
    -extract /boot/grub/edition.cfg "$tmp/menu" \
    -extract /boot/grub/theme/mahi-logo.png "$tmp/mark.png" \
    -extract /live/filesystem.squashfs "$tmp/root.squashfs"
test -s "$tmp/mark.png"
grep -Eq 'linux[[:space:]]+/live/vmlinuz-' "$tmp/menu"
grep -Eq 'initrd[[:space:]]+/live/initrd.img-' "$tmp/menu"

# Match exact paths, regardless of the directory prefix used by unsquashfs.
unsquashfs -no-progress -ls "$tmp/root.squashfs" | cut -d/ -f2- > "$tmp/list"
present() { grep -Fxq "$1" "$tmp/list" || { echo "Missing $1" >&2; exit 1; }; }
absent() { if grep -Fxq "$1" "$tmp/list"; then echo "Unexpected $1" >&2; exit 1; fi; }
for path in usr/bin/qterminal usr/bin/xfce4-session usr/share/backgrounds/mahi/mahi-wallpaper.png \
            usr/share/plymouth/themes/mahi-boot/mahi-boot.script usr/share/plymouth/themes/mahi-boot/frames/frame_0096.png \
            usr/share/qtermwidget5/color-schemes/MahiAbyssal.colorscheme etc/skel/.zshrc; do
    present "$path"
done
absent etc/skel/.config/autostart/mahi-installer.desktop
if [[ "$edition" == installer ]]; then
    test "$(grep -c '^menuentry ' "$tmp/menu")" -eq 1
    grep -Fq 'mahi.installer=1' "$tmp/menu"
    present usr/bin/install-debian
    present usr/bin/calamares
    present home/mahi/.config/autostart/mahi-installer.desktop
    present etc/calamares/modules/removeuser.conf
    unsquashfs -cat "$tmp/root.squashfs" etc/calamares/settings.conf > "$tmp/settings"
    grep -Eq '^[[:space:]]*-[[:space:]]+removeuser[[:space:]]*$' "$tmp/settings"
else
    test "$(grep -c '^menuentry ' "$tmp/menu")" -eq 4
    grep -Fq 'MAHI Live (GUI Desktop)' "$tmp/menu"
    absent usr/bin/install-debian
    absent usr/bin/calamares
    absent home/mahi/.config/autostart/mahi-installer.desktop
fi
echo "Verified MAHI Desktop $edition boot records and filesystem."
