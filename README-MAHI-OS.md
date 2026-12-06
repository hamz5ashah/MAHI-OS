# ماہی (`mahi.iso`) — Debian `live-build` Linux OS Build Guide

A Debian 12 (`bookworm`) x86_64 live-build security Linux OS with **dual GUI (XFCE4) + Pure CLI (Headless)** modes, abyssal teal (`#030e14`) & luminous ice-cyan (`#5be2ff`) aesthetics, native **English, اردو (Urdu), and Roman Urdu** UI support, an 8-second Video-to-Plymouth boot animation, Wireshark/Burp Suite Pro workflows, a Calamares disk installer, and hardened host defaults.

> **Experimental kernel track:** `kernel/` contains a separate from-scratch Rust `no_std` x86_64 UEFI kernel track (`make -C kernel check`). It does **not** modify or replace the Debian/Linux ISO until it passes its staged acceptance gates.

---

## 1. Prerequisites (Debian 12/13 or a Debian-based WSL2 — NOT Ubuntu)

```bash
sudo apt-get update && sudo apt-get install -y \
  live-build debootstrap squashfs-tools xorriso isolinux syslinux-common \
  grub-pc-bin grub-efi-amd64-bin mtools dosfstools \
  ffmpeg python3 python3-pil \
  qemu-system-x86 qemu-utils ovmf
```

> **Build host must be Debian, not Ubuntu.** `build.sh` calls `lb config` with `--bootloaders` (plural), `--image-name`, and `--updates`. Ubuntu 22.04 (jammy)'s `live-build` package is an older `3.0~a57` build that only has singular `--bootloader` (without `grub-efi`), and has neither `--image-name` nor `--updates`. Use Debian 12 (`bookworm`) or 13 (`trixie`) on bare metal, in a VM, or as a Debian WSL2 image.
>
> **WSL2 Note:** Always clone/copy this project inside the native Linux filesystem (e.g. `~/mahi-os`, NOT `/mnt/c/...`) so Linux permissions, symlinks, and chroot devices work reliably during `lb build`.

---

## 2. Place Brand & Optional Assets

Copy your custom assets into `assets/` (if any file is omitted, `build.sh` synthesizes an abyssal teal `#030e14` & luminous ice-cyan `#5be2ff` fallback automatically):

```bash
mkdir -p assets
cp /path/to/your/boot-animation.mp4 assets/boot-animation.mp4
cp /path/to/your/mahi-logo.png      assets/mahi-logo.png
cp /path/to/your/mahi-wallpaper.png assets/mahi-wallpaper.png

# Optional: bundle your licensed Burp Suite Professional JAR directly into the ISO
cp /path/to/burpsuite_pro.jar       assets/burpsuite_pro.jar
```

---

## 3. Build `mahi.iso` (With Full Per-Step Debug Logs)

```bash
python3 scripts/verify-bookworm-packages.py
sudo bash ./build.sh
```

> **Windows / Git `100644` File-Mode Note:** Workflows and commands in this guide invoke scripts explicitly via `bash ./build.sh`, `bash ./run-qemu.sh`, and `bash ./scripts/smoke-test-iso.sh` so repositories committed from Windows (where NTFS tracks files as `100644`) never fail with `Permission denied`. `.gitattributes` enforces LF line endings (`eol=lf`) for `*.sh`, `*.hook.chroot`, and `config/includes.chroot/usr/local/bin/*`. If you commit new or updated scripts from Windows and want to record executable bits in Git, run:
> ```bash
> git update-index --chmod=+x build.sh run-qemu.sh scripts/*.sh config/hooks/live/*.hook.chroot config/includes.chroot/usr/local/bin/*
> ```

### Debugging & Inspecting Build Logs
Every build step logs both to the live terminal and to `logs/`:
- `logs/latest.log` — Symlink to the full master build log (`logs/build-YYYYMMDD-HHMMSS.log`)
- `logs/step-01-preflight-*.log` — Host tool & disk checks
- `logs/step-02-assets-*.log` — Brand asset staging & fallback checks
- `logs/step-03-plymouth-video-*.log` — `ffmpeg` frame extraction & 128-color indexed-palette quantization (default `640x360 @ 12 FPS`, `<= 10 MiB` initrd budget; override via `PLYMOUTH_WIDTH`/`PLYMOUTH_HEIGHT`/`PLYMOUTH_FPS`/`PLYMOUTH_COLORS`)
- `logs/step-04-lb-config-*.log` — Debian `live-build` configuration
- `logs/step-05-lb-build-*.log` — Full bootstrap, package install, chroot hooks, squashfs, and ISO creation
- `logs/build-summary.txt` — Final ISO path, size, and SHA256 checksum

---

## 4. Test `mahi.iso` in QEMU/KVM & VirtualBox

### QEMU/KVM — GUI Desktop Mode (8GB RAM, KVM, VirtIO GPU)
```bash
bash ./run-qemu.sh
```

### QEMU/KVM — Pure CLI / Headless Serial Console Mode
```bash
bash ./run-qemu.sh --cli
# At GRUB prompt select: "ماہی Live (Pure CLI / Headless)"
# Exit QEMU monitor anytime with: Ctrl+A then X
```

### QEMU/KVM — UEFI & USB Persistence Test
```bash
qemu-img create -f raw persistence.img 8G
mkfs.ext4 -L persistence persistence.img
bash ./run-qemu.sh --uefi --persist persistence.img
```

### QEMU/KVM — Headless CI Smoke Test (`scripts/smoke-test-iso.sh`)
```bash
# Legacy BIOS (default): boots Pure CLI over serial, runs ALL runtime checks, and writes JSON summary
bash ./scripts/smoke-test-iso.sh \
  --iso ./mahi.iso \
  --log logs/smoke-test-bios.log \
  --summary logs/smoke-summary-bios.json

# UEFI (OVMF):
bash ./scripts/smoke-test-iso.sh \
  --iso ./mahi.iso \
  --uefi \
  --timeout 300 \
  --log logs/smoke-test-uefi.log \
  --summary logs/smoke-summary-uefi.json
```

### VirtualBox (Windows / macOS / Linux)
1. Create a new VM: Type **Linux**, Version **Debian (64-bit)**.
2. Allocate **4–8 GB RAM** and **4+ vCPUs**, Video Memory **128 MB** (VMSVGA, 3D acceleration optional).
3. Attach `mahi.iso` to the Optical Drive (Storage -> IDE/SATA controller).
4. Start the VM and choose **ماہی Live (GUI Desktop)** or **ماہی Live (Pure CLI / Headless)** in GRUB.
5. Live session login: username `mahi`, password `mahi` (root password is locked; use `sudo`).

### Bare-Metal Bootable USB Flash
```bash
sudo dd if=mahi.iso of=/dev/sdX bs=4M status=progress oflag=sync
```

---

## 5. Key Dual GUI + CLI Commands Inside ماہی

- **Mode Switcher:** `mahi-mode cli` | `mahi-mode gui` | `mahi-mode default [gui|cli]` | `startx`
- **Virtual TTYs & Remote SSH:** `Ctrl+Alt+F1..F6` (CLI), `Ctrl+Alt+F7` (GUI), `mahi-ssh on|off|status` (opt-in, key-only by default; use `mahi-ssh on --allow-password` only after changing your password with `passwd`).
- **Disk Installer:** Launch **Install ماہی** from the Desktop or Whisker Menu (`install-debian`, backed by Debian's `calamares-settings-debian` with dynamic build-time branding and `removeuser` hardening in Hook `0400`).
- **Tri-Lingual System:** `mahi-lang --set [en|ur|roman-ur]` | `mahi-lang --gui` | `Alt+Shift` keyboard switch (`xkb:us::eng`, `xkb:pk:urd-phonetic:urd`, and bookworm `m17n:ur:phonetic`).
  - *Immediate scope:* Updates `~/.config/mahi/lang` & `lang.env`, active IBus/XKB keyboard engine, XFCE panel language badge (`genmon-10`), and localized Mahi + Calamares (`install-debian.desktop`) launchers (with XFCE `gio` trust checksum refresh).
  - *New window / re-login scope:* `LANG`, `LC_MESSAGES`, and `GTK_TEXT_DIRECTION` apply to newly opened terminals and upstream GTK/XFCE applications (already-running windows do not hot-reload gettext locales).
  - *Known Debian 12 bookworm limits:* Roman Urdu has no POSIX glibc locale (upstream Debian tools use `en_US.UTF-8` while Mahi launchers/menus switch to Roman Urdu). Debian 12's `m17n-db` (`1.8.0-5`) ships only `ur-phonetic.mim` (a 1-to-1 single-key phonetic Urdu layout), **not** multi-word Roman-Urdu-to-Urdu transliteration; Roman Urdu mode therefore keeps `xkb:us::eng` active for Latin typing, and `Alt+Shift` toggles Urdu script at any time.
- **Hardening Defaults:**
  - **Root account locked** (`passwd -l root`): prevents a hardcoded root password from leaking onto live sessions or Calamares-installed disks (`calamares-settings-debian` sets `setRootPassword: false`).
  - **Live-only passwordless sudo & live-user cleanup:** Hook `0010` does not write `/etc/sudoers.d/mahi`; Debian `live-config` (`0040-sudo`) provides live-session passwordless sudo in `/etc/sudoers.d/live` and is removed by Calamares on disk install, so installed systems require a password for `sudo`. Hook `0400` also enables Calamares's `removeuser` module (`username: mahi`) before `users` so the temporary live account `mahi` does not persist on installed disks.
  - **OpenSSH disabled & key-only by default:** `/etc/ssh/sshd_config.d/50-mahi-hardening.conf` enforces `PermitRootLogin no`, `PasswordAuthentication no`, `KbdInteractiveAuthentication no`, `PermitEmptyPasswords no`, `X11Forwarding no`, and `MaxAuthTries 3`. `mahi-ssh on` opens rate-limited `ufw limit 22/tcp`, and `mahi-ssh off` disables SSH and closes port `22/tcp`.
  - **Default-deny firewall (`ufw`):** Hook `0150` enables `ufw.service` on boot with `DEFAULT_INPUT_POLICY="DROP"`, `DEFAULT_OUTPUT_POLICY="ACCEPT"`, and `DEFAULT_FORWARD_POLICY="DROP"`. Loopback, DHCPv4/v6, mDNS, and `RELATED,ESTABLISHED` traffic remain allowed by UFW's `before.rules`/`before6.rules`; open inbound lab listener ports explicitly with `sudo ufw allow <port>/tcp`.
- **Performance Tuning:** `perf-mode [performance|balanced|powersave|status|--menu]`
- **Packet Capture:** `ws-cap live -i eth0 -f "http or dns"` | `ws-cap save --gui` | `ws-cap analyze file.pcapng --http`
- **Burp Suite Pro:** `burpsuite-pro` | `burp-cli headless --project audit.burp` | `burp-cli scan https://target` | `burp-cli issues 1 --export report.json` | `burp-cli proxy --port 8080 --upstream 127.0.0.1:8081`
- **Verification & Pre-Build Audit:**
  - `python3 scripts/verify-bookworm-packages.py` — Audits every package in `config/package-lists/mahi.list.chroot` against Debian 12 (`bookworm`) indexes.
  - `python3 -m pytest tests -v` — Runs syntax, schema, no-AI regression, bootloader, Calamares, tri-lingual, hardening, and `burp-cli` checks.
  - `bash ./scripts/smoke-test-iso.sh --iso ./mahi.iso --summary logs/smoke-summary-bios.json` — Headless QEMU runtime assertion suite against a built `mahi.iso` (exits 0/1 for CI).
  - `make -C kernel check` — Builds and runs the experimental Rust `no_std` kernel host unit tests and QEMU/OVMF serial boot test.

---

## 6. First Real Build Checklist (Debian 12/13 KVM Host)

Run these commands in order on a **Debian 12 (`bookworm`) or Debian 13 (`trixie`)** machine with KVM (`/dev/kvm`) and at least **25 GB free disk space**:

```bash
# 1. Confirm host distro, KVM device, and required tools
grep -E '^(PRETTY_NAME|VERSION_CODENAME)=' /etc/os-release
ls -l /dev/kvm
lb --version

# 2. Run static repo & package-index preflight checks (fast, no root needed)
python3 -m pytest tests -v -s
python3 scripts/verify-bookworm-packages.py

# 3. Build mahi.iso (logs every step under logs/)
sudo bash ./build.sh

# 4. Inspect initrd size (confirm Plymouth video frames did not bloat initrd)
ls -lh binary/live/initrd.img-* mahi.iso
cat logs/build-summary.txt

# 5. Run headless QEMU/KVM smoke tests (Legacy BIOS + UEFI)
bash ./scripts/smoke-test-iso.sh --iso ./mahi.iso --timeout 240 --log logs/smoke-test-bios.log --summary logs/smoke-summary-bios.json
bash ./scripts/smoke-test-iso.sh --iso ./mahi.iso --uefi --timeout 240 --log logs/smoke-test-uefi.log --summary logs/smoke-summary-uefi.json

# 6. Optional interactive GUI + Calamares disk install verification
bash ./run-qemu.sh
```

### Expected Passing Output
- `pytest tests`: all tests pass (including `tests/test_smoke_harness.py`) and `[NoAI-Scan]` prints every scanned required root file (`.env.example`, `vite.config.ts`, `README.md`, `README-MAHI-OS.md`, `metadata.json`, `package.json`, `build.sh`).
- `verify-bookworm-packages.py`: `All 146 packages verified present in Debian 12 (bookworm).`
- `sudo bash ./build.sh`: exits `0`, produces `./mahi.iso` and `logs/build-summary.txt` with SHA256 checksum.
- `smoke-test-iso.sh` (both BIOS and UEFI): prints `[PASS]` for `live_boot_login`, `mahi_auth`, `live_sudo_nopasswd`, `ufw_default_deny`, `ssh_disabled`, `root_locked`, `sshd_hardening_dropin`, `calamares_removeuser_cfg`, `plymouth_mahi_theme`, `lightdm_live_autologin`, and `mahi_lang_ur`, writes `logs/smoke-summary-<bios|uefi>.json`, and exits `0`.

### Logs to Send Back If Anything Fails
Attach or paste these exact files from `logs/`:
1. `logs/build-summary.txt` (if build completed)
2. `logs/latest.log` (or the last ~200 lines of whichever `logs/step-0X-*.log` failed)
3. `logs/smoke-summary-bios.json`, `logs/smoke-summary-uefi.json`, `logs/smoke-test-bios.log`, and `logs/smoke-test-uefi.log` (if a QEMU smoke test failed)
4. Output of `ls -lh binary/live/initrd.img-*` (if Plymouth boot or initramfs generation failed)

