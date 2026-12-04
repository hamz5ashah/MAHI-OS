# ماہی (`mahi.iso`) — Debian `live-build` Linux OS Build Guide

A production-ready x86_64 Linux OS build project compiled with Debian `live-build`, modeled after a supercharged Kali Linux with **first-class dual GUI (XFCE4) + Pure CLI (Headless)** parity, abyssal teal (`#030e14`) & luminous ice-cyan (`#5be2ff`) aesthetics, native **English, اردو (Urdu), and Roman Urdu** support, an 8-second Video-to-Plymouth boot animation, dual Wireshark/Burp Suite Pro workflows, and a built-in autonomous multi-provider AI agent.

---

## 1. Prerequisites (Debian 12/13 or a Debian-based WSL2 — NOT Ubuntu)

```bash
sudo apt-get update && sudo apt-get install -y \
  live-build debootstrap squashfs-tools xorriso isolinux syslinux-common \
  grub-pc-bin grub-efi-amd64-bin mtools dosfstools \
  ffmpeg pngquant python3 python3-pil \
  qemu-system-x86 qemu-utils ovmf
```

> **Build host must be Debian, not Ubuntu.** `build.sh` calls `lb config` with `--bootloaders` (plural), `--image-name`, and `--updates`. Ubuntu 22.04 (jammy)'s `live-build` package is a much older `3.0~a57` build that only has the singular `--bootloader` (and doesn't list `grub-efi` as one of its values), and has neither `--image-name` nor `--updates` at all — `lb config` will reject these flags outright on that host. Use Debian 12 (bookworm) or 13 (trixie) instead, on bare metal, in a VM, or as a WSL2 distro (the default WSL2 "Ubuntu" distro does **not** qualify — install a Debian WSL2 image instead).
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
chmod +x build.sh run-qemu.sh scripts/build-plymouth-from-video.sh scripts/generate-default-assets.py
sudo ./build.sh
```

### Debugging & Inspecting Build Logs
Every build step logs both to the live terminal and to `logs/`:
- `logs/latest.log` — Symlink to the full master build log (`logs/build-YYYYMMDD-HHMMSS.log`)
- `logs/step-01-preflight-*.log` — Host tool & disk checks
- `logs/step-02-assets-*.log` — Brand asset staging & fallback checks
- `logs/step-03-plymouth-video-*.log` — `ffmpeg` frame extraction & `pngquant` optimization
- `logs/step-04-lb-config-*.log` — Debian `live-build` configuration
- `logs/step-05-lb-build-*.log` — Full bootstrap, package install, chroot hooks, squashfs, and ISO creation
- `logs/build-summary.txt` — Final ISO path, size, and SHA256 checksum

---

## 4. Test `mahi.iso` in QEMU/KVM & VirtualBox

### QEMU/KVM — GUI Desktop Mode (8GB RAM, KVM, VirtIO GPU)
```bash
./run-qemu.sh
```

### QEMU/KVM — Pure CLI / Headless Serial Console Mode
```bash
./run-qemu.sh --cli
# At GRUB prompt select: "ماہی Live (Pure CLI / Headless)"
# Exit QEMU monitor anytime with: Ctrl+A then X
```

### QEMU/KVM — UEFI & USB Persistence Test
```bash
qemu-img create -f raw persistence.img 8G
mkfs.ext4 -L persistence persistence.img
./run-qemu.sh --uefi --persist persistence.img
```

### VirtualBox (Windows / macOS / Linux)
1. Create a new VM: Type **Linux**, Version **Debian (64-bit)**.
2. Allocate **4–8 GB RAM** and **4+ vCPUs**, Video Memory **128 MB** (VMSVGA, 3D acceleration optional).
3. Attach `mahi.iso` to the Optical Drive (Storage -> IDE/SATA controller).
4. Start the VM and choose **ماہی Live (GUI Desktop)** or **ماہی Live (Pure CLI / Headless)** in GRUB.
5. Default login: username `mahi`, password `mahi` (passwordless `sudo`).

### Bare-Metal Bootable USB Flash
```bash
sudo dd if=mahi.iso of=/dev/sdX bs=4M status=progress oflag=sync
```

---

## 5. Key Dual GUI + CLI Commands Inside ماہی

- **Mode Switcher:** `mahi-mode cli` | `mahi-mode gui` | `mahi-mode default [gui|cli]` | `startx`
- **Virtual TTYs & Remote SSH:** `Ctrl+Alt+F1..F6` (CLI), `Ctrl+Alt+F7` (GUI), `mahi-ssh on|off`
- **Tri-Lingual System:** `mahi-lang --set [en|ur|roman-ur]` | `mahi-lang --gui` | `Alt+Shift` keyboard switch (`xkb:us::eng`, `xkb:pk:urd-phonetic:urd`, and bookworm `m17n:ur:phonetic`).
  - *Scope:* Switching immediately updates Mahi app & Calamares installer launchers, XFCE panel badge, keyboard/IBus engine, and `mahi-assistant` GUI/CLI/AI language. Upstream GTK/XFCE applications pick up `LANG`/`LC_MESSAGES`/`GTK_TEXT_DIRECTION` on new windows or re-login (Roman Urdu uses `en_US.UTF-8` for upstream POSIX tools since no `roman-ur` glibc locale exists).
- **Performance Tuning:** `perf-mode [performance|balanced|powersave|status|--menu]`
- **Packet Capture:** `ws-cap live -i eth0 -f "http or dns"` | `ws-cap save --gui` | `ws-cap analyze file.pcapng --http`
- **Burp Suite Pro:** `burpsuite-pro` | `burp-cli headless --project audit.burp` | `burp-cli scan https://target` | `burp-cli issues 1 --export report.json` | `burp-cli proxy --port 8080 --upstream 127.0.0.1:8081`
- **Autonomous AI Agent:** `mahi-assistant-gui` (`Super+Space`, dedicated shortcut — no conflict with `Alt+Shift` keyboard toggle), `mahi-agent` (REPL), or pipe CLI output:
  ```bash
  # Providers: gemini (gemini-4-neon), claude (claude-sonnet-4-6), deepseek (deepseek-flash / deepseek-v4-pro), phantom/ollama (qwen2.5vl / qwen2.5-coder)
  nmap -sV 10.10.10.1 | mahi-agent --provider deepseek "roman urdu mein explain karo"
  mahi-agent --auto "check open listening ports and summarize risks"
  ```
  - **Trust Boundary (`--auto`):** Defaults to `--auto-policy read_only` (only read-only inspection/recon commands auto-run; mutating/network-write commands require interactive confirmation or block fail-closed when piped) and fences all scan/tool output in `<untrusted_data>` tags so hidden instructions cannot steer actions. Destructive shell commands are gated unconditionally.
  - **Custom Tools:** Add declarative JSON tool manifests in `~/.config/mahi-assistant/tools/*.json` (fixed executable with `shell=False`, regex-validated parameters, shell/interpreter binaries forbidden) or register tools programmatically via `ToolRegistry`.
- **Emergency Kill-Switch:** Press `Ctrl+Alt+K` or move the cursor to top-left corner `(0,0)`.
- **Pre-Build Package Audit:** Run `python3 scripts/verify-bookworm-packages.py` to verify every package in `config/package-lists/mahi.list.chroot` against Debian 12 (`bookworm`) indexes before building.

