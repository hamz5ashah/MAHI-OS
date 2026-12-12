# ماہی Live and Installer — Debian `live-build` Linux OS Build Guide

A Debian 12 (`bookworm`) x86_64 live-build security Linux OS with **dual GUI (XFCE4) + Pure CLI (Headless)** modes, abyssal teal (`#030e14`) & luminous ice-cyan (`#5be2ff`) aesthetics, native **English, اردو (Urdu), and Roman Urdu** UI support, an 8-second Video-to-Plymouth boot animation, Wireshark/Burp Suite Pro workflows, a Calamares disk installer, and hardened host defaults.

> **Experimental kernel track:** `kernel/` contains a separate from-scratch Rust `no_std` x86_64 UEFI kernel track (`make -C kernel check`). It does **not** modify or replace the Debian/Linux ISO until it passes its staged acceptance gates.

---

## 1. Prerequisites (Debian 12/13 or a Debian-based WSL2 — NOT Ubuntu)

```bash
sudo apt-get update && sudo apt-get install -y \
  live-build debootstrap squashfs-tools xorriso isolinux syslinux-common \
  grub-pc-bin grub-efi-amd64-bin mtools dosfstools \
  ffmpeg python3 python3-pil fonts-dejavu-core initramfs-tools-core zstd \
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
```

> **No proprietary JARs in `assets/` or either ISO:** `build.sh` and Hook `0200` never download, copy, or embed `burpsuite_pro.jar` into the ISO (`.gitignore` ignores `burpsuite_pro.jar` and `assets/*.jar`). Install your own licensed JAR at runtime inside Mahi OS via `sudo burp-cli install-jar /path/to/burpsuite_pro.jar`.

---

## 3. Build Live and Installer images

| Image | Purpose | Single build |
|---|---|---|
| `mahi-live.iso` | XFCE, headless CLI, persistent USB or read-only CLI. Calamares and its launchers are excluded. | `sudo bash ./build.sh live` |
| `mahi-installer.iso` | One **Install MAHI** entry starts an XFCE session with the interactive Calamares wizard. Installation requires your confirmation. | `sudo bash ./build.sh installer` |

Both images use the same desktop files. The installer starts only in the temporary session on the Installer media. Cancelling leaves the desktop available for retry. The installed user starts a normal XFCE session.

To build and verify both images, run the following commands.

```bash
python3 scripts/verify-bookworm-packages.py
sudo bash ./build.sh
sha256sum -c mahi-live.iso.sha256 mahi-installer.iso.sha256
```

Each edition stages an isolated live-build tree under `build/`. Use `sudo KEEP_BUILD=1 bash ./build.sh live` to keep that tree for debugging. Set `ISO_OUTPUT` only for a single edition.

> **Windows / Git `100644` File-Mode Note:** Workflows and commands in this guide invoke scripts explicitly via `bash ./build.sh`, `bash ./run-qemu.sh`, and `bash ./scripts/smoke-test-iso.sh` so repositories committed from Windows (where NTFS tracks files as `100644`) never fail with `Permission denied`. `.gitattributes` enforces LF line endings (`eol=lf`) for `*.sh`, `*.hook.chroot`, and `config/includes.chroot/usr/local/bin/*`. If you commit new or updated scripts from Windows and want to record executable bits in Git, run:
> ```bash
> git update-index --chmod=+x build.sh run-qemu.sh scripts/*.sh config/hooks/live/*.hook.chroot config/includes.chroot/usr/local/bin/*
> ```

### Debugging & Inspecting Build Logs
Every build step logs both to the live terminal and to `logs/`:
- `logs/latest.log` — Symlink to the full master build log (`logs/build-<edition>-YYYYMMDD-HHMMSS.log`)
- `logs/step-01-preflight-*.log` — Host tool & disk checks
- `logs/step-02-assets-*.log` — Brand asset staging & fallback checks
- `logs/step-03-plymouth-video-*.log` — `ffmpeg` frame extraction & 128-color indexed-palette quantization (default `640x360 @ 12 FPS`, `<= 10 MiB` initrd budget; override via `PLYMOUTH_WIDTH`/`PLYMOUTH_HEIGHT`/`PLYMOUTH_FPS`/`PLYMOUTH_COLORS`)
- `logs/step-04-lb-config-*.log` — Debian `live-build` configuration
- `logs/step-05-lb-build-*.log` — Full bootstrap, package install, chroot hooks, squashfs, and ISO creation
- `logs/build-summary-<edition>.txt` — Final ISO path, size, and SHA256 checksum

---

## 4. Test `mahi-live.iso` in QEMU/KVM & VirtualBox

### QEMU/KVM — GUI Desktop Mode (8GB RAM, KVM, VirtIO GPU)
```bash
bash ./run-qemu.sh
```

### QEMU/KVM — Pure CLI / Headless Serial Console Mode
```bash
bash ./run-qemu.sh --cli
# At GRUB prompt select: "MAHI Live (Pure CLI / Headless)"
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
  --iso ./mahi-live.iso \
  --log logs/smoke-test-bios.log \
  --summary logs/smoke-summary-bios.json

# UEFI (OVMF):
bash ./scripts/smoke-test-iso.sh \
  --iso ./mahi-live.iso \
  --uefi \
  --timeout 300 \
  --log logs/smoke-test-uefi.log \
  --summary logs/smoke-summary-uefi.json
```

### VirtualBox (Windows / macOS / Linux)
1. Create a new VM: Type **Linux**, Version **Debian (64-bit)**.
2. Allocate **4–8 GB RAM** and **4+ vCPUs**, Video Memory **128 MB** (VMSVGA, 3D acceleration optional).
3. Attach `mahi-live.iso` to the Optical Drive (Storage -> IDE/SATA controller).
4. Start the VM and choose **MAHI Live (GUI Desktop)** or **MAHI Live (Pure CLI / Headless)** in GRUB.
5. Live session login: username `mahi`, password `mahi` (root password is locked; use `sudo`).

### Bare-Metal Bootable USB Flash
```bash
sudo dd if=mahi-live.iso of=/dev/sdX bs=4M status=progress oflag=sync
```

---

## 5. Key Dual GUI + CLI Commands Inside ماہی

- **Mode Switcher:** `mahi-mode cli` | `mahi-mode gui` | `mahi-mode default [gui|cli]` | `startx`
- **Virtual TTYs & Remote SSH:** `Ctrl+Alt+F1..F6` (CLI), `Ctrl+Alt+F7` (GUI), `mahi-ssh on|off|status` (opt-in, key-only by default; use `mahi-ssh on --allow-password` only after changing your password with `passwd`).
- **Disk Installer:** Launch **Install ماہی** from the Desktop or Whisker Menu (`install-debian`, backed by Debian's `calamares-settings-debian` with dynamic build-time branding and `removeuser` hardening in Hook `0400`).
- **Tri-Lingual System:** `mahi-lang --set [en|ur|roman-ur]` | `mahi-lang --gui` | `Alt+Shift` keyboard switch (`xkb:us::eng`, `xkb:pk:urd-phonetic:urd`, and bookworm `m17n:ur:phonetic`).
  - *Immediate scope:* Updates `~/.config/mahi/lang` & `lang.env`, active XKB keyboard layouts, XFCE panel language badge (`genmon-10`), and localized Mahi + Calamares (`install-debian.desktop`) launchers (with XFCE `gio` trust checksum refresh).
  - *New window / re-login scope:* `LANG`, `LC_MESSAGES`, and `GTK_TEXT_DIRECTION` apply to newly opened terminals and upstream GTK/XFCE applications (already-running windows do not hot-reload gettext locales).
  - *Known Debian 12 bookworm limits:* Roman Urdu has no POSIX glibc locale (upstream Debian tools use `en_US.UTF-8` while Mahi launchers/menus switch to Roman Urdu). Debian 12's `m17n-db` (`1.8.0-5`) ships only `ur-phonetic.mim` (a 1-to-1 single-key phonetic Urdu layout), **not** multi-word Roman-Urdu-to-Urdu transliteration; Roman Urdu mode therefore keeps `xkb:us::eng` active for Latin typing, and `Alt+Shift` toggles Urdu script at any time.
- **Hardening Defaults:**
  - **Root account locked** (`passwd -l root`): prevents a hardcoded root password from leaking onto live sessions or Calamares-installed disks (`calamares-settings-debian` sets `setRootPassword: false`).
  - **Live-only passwordless sudo & live-user cleanup:** Hook `0010` does not write `/etc/sudoers.d/mahi`; Debian `live-config` (`0040-sudo`) provides live-session passwordless sudo in `/etc/sudoers.d/live` and is removed by Calamares on disk install, so installed systems require a password for `sudo`. Hook `0400` also enables Calamares's `removeuser` module (`username: mahi`) before `users` so the temporary live account `mahi` does not persist on installed disks.
  - **OpenSSH disabled & key-only by default:** `/etc/ssh/sshd_config.d/50-mahi-hardening.conf` enforces `PermitRootLogin no`, `PasswordAuthentication no`, `KbdInteractiveAuthentication no`, `PermitEmptyPasswords no`, `X11Forwarding no`, and `MaxAuthTries 3`. `mahi-ssh on` opens rate-limited `ufw limit 22/tcp`, and `mahi-ssh off` disables SSH and closes port `22/tcp`.
  - **Default-deny firewall (`ufw`):** Hook `0150` enables `ufw.service` on boot with `DEFAULT_INPUT_POLICY="DROP"`, `DEFAULT_OUTPUT_POLICY="ACCEPT"`, and `DEFAULT_FORWARD_POLICY="DROP"`. Loopback, DHCPv4/v6, mDNS, and `RELATED,ESTABLISHED` traffic remain allowed by UFW's `before.rules`/`before6.rules`; open inbound lab listener ports explicitly with `sudo ufw allow <port>/tcp`.
- **Performance Tuning:** `perf-mode [performance|balanced|powersave|status|--menu]`
- **Packet Capture:** `ws-cap live -i eth0 -f "http or dns"` | `ws-cap save --gui` | `ws-cap analyze file.pcapng --http`
- **Burp Suite Pro (Bring Your Own Licensed JAR):**
  - *Included in the ISO:* Java 17 runtime (`openjdk-17-jre`), launcher (`/usr/local/bin/burpsuite-pro`), CLI companion (`/usr/local/bin/burp-cli`), XFCE menu entry (`burpsuite-pro.desktop`), tri-lingual missing-JAR prompts (`en` / `ur` / `roman-ur`), and per-user config scaffolding (`~/.BurpSuite/UserConfigPro.json`).
  - *Not included in the ISO:* `burpsuite_pro.jar` is proprietary software owned by PortSwigger Ltd. Under PortSwigger's EULA (`https://portswigger.net/burp/eula`, clauses 2.1, 2.3(g)(i), and 2.3(i)), the licence is non-transferable and redistributing the software in whole or in part without prior written consent is prohibited. Neither `build.sh` nor Hook `0200` downloads or embeds the JAR.
  - *Runtime installation (user-supplied):* Download your own licensed `burpsuite_pro.jar` from your PortSwigger account inside the live or installed OS, then run:
    ```bash
    sudo burp-cli install-jar /path/to/burpsuite_pro.jar
    ```
    (`burp-cli install-jar` validates that the file is a readable ZIP/JAR archive, installs it atomically to `/opt/burpsuite-pro/burpsuite_pro.jar` with mode `0644`, and never reads, prints, or stores license keys.)
  - *Usage after installing your JAR:* `burpsuite-pro` | `burp-cli headless --project audit.burp` | `burp-cli scan https://target` | `burp-cli issues 1 --export report.json` | `burp-cli proxy --port 8080 --upstream 127.0.0.1:8081` (note: `burp-cli proxy` uses open-source `mitmproxy` and works without a Burp JAR).
- **Verification & Pre-Build Audit:**
  - `python3 scripts/verify-bookworm-packages.py` — Audits every package in `config/package-lists/mahi.list.chroot` against Debian 12 (`bookworm`) indexes.
  - `python3 -m pytest tests -v` — Runs syntax, schema, no-AI regression, bootloader, Calamares, tri-lingual, hardening, and `burp-cli` checks.
  - `bash ./scripts/smoke-test-iso.sh --iso ./mahi-live.iso --summary logs/smoke-summary-bios.json` — Headless QEMU runtime assertion suite against a built `mahi-live.iso` (exits 0/1 for CI).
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

# 3. Build both images (logs every step under logs/)
sudo bash ./build.sh

# 4. Confirm separate output and checksums
sha256sum -c mahi-live.iso.sha256 mahi-installer.iso.sha256
cat logs/build-summary-{live,installer}.txt

# 5. Run headless QEMU/KVM smoke tests (Legacy BIOS + UEFI)
bash ./scripts/smoke-test-iso.sh --iso ./mahi-live.iso --timeout 240 --log logs/smoke-test-bios.log --summary logs/smoke-summary-bios.json
bash ./scripts/smoke-test-iso.sh --iso ./mahi-live.iso --uefi --timeout 240 --log logs/smoke-test-uefi.log --summary logs/smoke-summary-uefi.json

# 6. Inspect the GUI and installer separately
bash ./run-qemu.sh
bash ./run-qemu.sh --iso ./mahi-installer.iso
```

### Expected Passing Output
- `pytest tests`: all tests pass (including `tests/test_smoke_harness.py`) and `[NoAI-Scan]` prints every scanned required root file (`.env.example`, `vite.config.ts`, `README.md`, `README-MAHI-OS.md`, `metadata.json`, `package.json`, `build.sh`).
- The package check covers both the common list and the installer addition.
- A default build writes `mahi-live.iso`, `mahi-installer.iso`, a SHA256 file for each, and two build summaries.
- The BIOS and UEFI headless tests use Live entry 2. They verify session defaults, desktop assets and the absence of installer files. The Installer build checks for the Calamares executable, its live-only autostart and the temporary account cleanup configuration.

### Logs to Send Back If Anything Fails
Attach or paste these exact files from `logs/`:
1. `logs/build-summary-<edition>.txt` (if build completed)
2. `logs/latest.log` (or the last ~200 lines of whichever `logs/step-0X-*.log` failed)
3. `logs/smoke-summary-bios.json`, `logs/smoke-summary-uefi.json`, `logs/smoke-test-bios.log`, and `logs/smoke-test-uefi.log` (if a QEMU smoke test failed)
4. Output of `ls -lh build/*/binary/live/initrd.img-*` (if Plymouth boot or initramfs generation failed)

---

## 7. VMware graphical checks

1. Boot each image in a fresh VM. Try BIOS and UEFI. Look for the MAHI artwork and readable menu labels. The fallback console uses the same ASCII entry names.
2. Choose the graphical entry. The Plymouth theme starts with the logo, decodes the video one frame at a time and holds the logo until the desktop is ready. A fast boot may finish before the clip ends. CLI modes intentionally skip the animation.
3. On Live, confirm the MAHI wallpaper fills the screen on all workspaces after resizing. Check that the top panel fits, there is one language badge, and no input-method warning or installer shortcut appears.
4. Open QTerminal with **Super+Enter** or **Ctrl+Alt+T**. Check the dark background, colored prompt, text selection and a second tab. **Alt+Shift** switches between English and Urdu Phonetic. **Super+L** opens the language selector.
5. On Installer, confirm the welcome screen opens. Cancel to test without writing a disk. For an end-to-end installation test, use a disposable VM disk, eject the ISO and confirm the next boot opens the installed session.

The theme compiler uses `assets/boot-animation.mp4` at 12 fps by default. The build parses the script with Debian's Plymouth plugin and checks the generated initrd for the logo, plugin, script and every frame. Rebuild the media to pick up changes. Existing profiles can retain older XFCE and QTerminal settings.

## 8. ISO Size Budget, Optional Heavy Packages & GitHub Releases

GitHub Releases limits each individual release asset to **under 2 GiB** (`https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases`). The first green CI ISO build (`157df5a`) was **2.8 GB** because Hook `0200` previously embedded PortSwigger's ~600–650 MiB already-compressed `burpsuite_pro.jar`, `--apt-indices` and `--firmware-binary` were enabled, and chroot apt caches/docs/manpages/unused locales were unstripped.

### Historical Debian 12 package size estimates before the edition split

Computed directly from Debian 12 `bookworm` `Packages.gz` (`main`, `contrib`, `non-free`, `non-free-firmware`) using `python3 scripts/analyze-iso-size.py --top 15`:

| Dependency Closure (`required` + `important` + 146 manifest packages) | Packages | `.deb` Download Size | Uncompressed `Installed-Size` |
| --- | ---: | ---: | ---: |
| `Depends` only (`--apt-recommends false` baseline) | 1,178 | 1,020.3 MiB | 4,560.4 MiB |
| `Depends` + `Recommends` (current `--apt-recommends true`) | 1,780 | 1,393.0 MiB | 6,253.5 MiB |
| **Recommends delta alone** | **+602** | **+372.6 MiB** | **+1,693.1 MiB** |

#### Largest Manifest Entries by Unique Removal Savings (`Depends + Recommends`)

| Manifest Package | Unique Savings (`Installed-Size`) | Unique Savings (`.deb` `Size`) | Unique Pkgs | Full Subtree (`Installed-Size`) | Primary Weight Drivers |
| --- | ---: | ---: | ---: | ---: | --- |
| `hashcat` | 765.8 MiB | 112.1 MiB | 31 | 1,264.0 MiB | `llvm-15-dev` (287M), `libpocl2` (80M), `libclang-common-15-dev` (66.5M) |
| `binwalk` | 550.3 MiB | 87.3 MiB | 108 | 1,526.2 MiB | Recommends pull `libboost1.74-dev` (135M), `python3-scipy` (61M), `libopenblas-pthread-dev` (56M); Depends-only is just 68.0 MiB |
| `golang` | 443.4 MiB | 77.4 MiB | 8 | 495.5 MiB | `golang-1.19-go` (326.9M), `golang-1.19-src` (115.8M) |
| `firefox-esr` | 270.7 MiB | 72.7 MiB | 1 | 674.0 MiB | Core GUI browser (`firefox-esr`) |
| `docker.io` | 256.8 MiB | 63.7 MiB | 14 | 540.9 MiB | `docker.io` (144.1M), `containerd` (96.1M) |
| `calamares-settings-debian` | 198.4 MiB | 39.9 MiB | 163 | 1,173.4 MiB | Core Qt5/KF5 disk installer |
| `openjdk-17-jre` | 192.2 MiB | 44.1 MiB | 7 | 785.0 MiB | JVM runtime (required if user brings `burpsuite_pro.jar`) |
| `zenity` | 183.6 MiB | 50.4 MiB | 58 | 744.7 MiB | Pulls `libwebkit2gtk-4.1-0` (90.4M) + `pocketsphinx-en-us` (36M) |
| `xfce4` | 106.6 MiB | 30.8 MiB | 60 | 946.4 MiB | Core XFCE4 desktop environment |
| `firmware-iwlwifi` | 80.4 MiB | 8.9 MiB | 1 | 80.4 MiB | Intel Wi-Fi firmware blobs |
| `firmware-atheros` | 59.6 MiB | 16.0 MiB | 1 | 59.6 MiB | Qualcomm/Atheros Wi-Fi firmware blobs |
| `mitmproxy` | 46.1 MiB | 9.1 MiB | 28 | 227.6 MiB | Python + Rust TLS proxy (`burp-cli proxy`) |
| `fonts-noto-core` | 41.6 MiB | 11.6 MiB | 1 | 41.6 MiB | Multilingual/Urdu typography |
| `cmake` | 38.9 MiB | 10.4 MiB | 4 | 112.1 MiB | C/C++ build system |
| `xfce4-goodies` | 37.0 MiB | 10.3 MiB | 49 | 1,179.5 MiB | Extra XFCE panel plugins |

### Safe Changes Applied Now vs. Estimated ISO Impact

- **Applied now (safe, zero tool removals):**
  1. Removed proprietary `burpsuite_pro.jar` download/embedding from Hook `0200` and `build.sh`.
  2. Set `--apt-indices false` and `--firmware-binary false` in `build.sh` (keeping `--compression xz`, `--apt-recommends true`, and `--firmware-chroot true`).
  3. Added `config/hooks/live/9900-cleanup-iso-size.hook.chroot` to clean APT package caches/lists, strip `/usr/share/man`, `/usr/share/info`, `/usr/share/lintian`, non-`copyright` files under `/usr/share/doc` (preserving every `/usr/share/doc/*/copyright`), and non-`en*`/`ur*` locale files under `/usr/share/locale`.
- **Estimated ISO size (UNVERIFIED — estimate only until rebuilt in CI):**
  - Observed before (`157df5a`): **2.8 GB** (with ~600–650 MiB uncompressible `burpsuite_pro.jar`).
  - Estimated after the safe changes above: **~1.95–2.15 GB** (may sit near or slightly above the 1.9 GiB / 2 GiB single-file limit).

### Optional Heavy Packages & Flags (Proposed Only — NOT Applied)

None of the following open-source packages or flags have been removed/changed yet. Adopting any of them requires an explicit decision:

| Optional Change | Uncompressed Savings (`Installed-Size`) | `.deb` Savings | Trade-off |
| --- | ---: | ---: | --- |
| `--apt-recommends false` (restoring required XFCE/desktop recommends explicitly) | Up to 1,693.1 MiB | Up to 372.6 MiB | Cuts `binwalk` from 1,526 MiB to 68 MiB and trims ~600 indirect packages; must re-test GUI/sound/printing/network-manager in QEMU |
| `--firmware-chroot false` (keep explicit `firmware-*` packages in `mahi.list.chroot`) | Varies (hundreds of MiB) | Varies | Debian `live-build` `chroot_firmware` installs *every* package in `non-free-firmware` when enabled; disabling leaves only the explicit Wi-Fi/realtek/linux firmware packages listed in `mahi.list.chroot` |
| Remove `hashcat` | 765.8 MiB | 112.1 MiB | Drops GPU/OpenCL password recovery (`pocl`/`llvm-15-dev`); `john` and `hydra` remain installed |
| Remove `binwalk` | 550.3 MiB | 87.3 MiB | Drops firmware extraction tool (or keep it if `--apt-recommends false` is enabled, where it costs only 68 MiB) |
| Remove `golang` | 443.4 MiB | 77.4 MiB | Drops Go compiler toolchain (`python3`, `gcc`, `g++`, `make` remain installed) |
| Remove `docker.io` | 256.8 MiB | 63.7 MiB | Drops local container engine (also removes need for `docker` group in Calamares) |
| Remove `zenity` | 183.6 MiB | 50.4 MiB | Drops WebKit2GTK pull; `perf-mode --menu` and `burpsuite-pro` already fall back to CLI / `notify-send` |
| Remove `ffmpeg` from live manifest | 50.0 MiB (`Depends`-only, 45 pkgs) | 16.5 MiB | `ffmpeg` is required on the *build host* for Plymouth generation, not inside the live OS unless you transcode video inside the live session |

### Publishing a GitHub Release (`.github/workflows/publish-iso-release.yml`)

After `.github/workflows/iso.yml` succeeds and passes both BIOS and UEFI smoke tests, dispatch **Publish Mahi OS ISO Release** manually with the workflow `run_id` and a `tag` (e.g. `v1.0.0`):
- **Draft by default:** `publish_public` defaults to `false`, creating a **Draft** GitHub Release (`--draft`) so you can inspect the checksums and release notes before publishing.
- Download either `mahi-live-iso-<run_id>` or `mahi-installer-iso-<run_id>` from the ISO workflow. The release workflow requires both.
- Each verified image is named `mahi-<edition>-<tag>.iso`. Images larger than 1900 MiB are split independently. Follow the commands for your chosen edition in the release notes to verify its parts, concatenate and check its SHA256.

---

## 9. SECURITY / LEGAL

- **Authorized Use Only:** Mahi OS bundles open-source network diagnostics, packet capture, and security testing utilities intended strictly for authorized security assessments, research, education, and system administration on systems and networks you own or have explicit written permission to test.
- **No Redistribution of Proprietary Software:** Mahi OS does not bundle or redistribute third-party proprietary software. In particular, PortSwigger's Burp Suite Professional (`burpsuite_pro.jar`) is excluded from the repository, build pipeline, and ISO in accordance with PortSwigger's End User Licence Agreement (`https://portswigger.net/burp/eula`, clauses 2.1, 2.3(g)(i), and 2.3(i)). Users must obtain and manage their own licences directly from each vendor.
- **Open-Source Package Licences & Copyright Preservation:** All bundled OS packages come from official Debian 12 (`bookworm`) repositories (`main`, `contrib`, `non-free`, `non-free-firmware`), and `9900-cleanup-iso-size.hook.chroot` explicitly retains every `/usr/share/doc/*/copyright` file in the image.
- **Informational Notice Only:** This section summarizes project policy and linked primary vendor/platform terms (PortSwigger EULA: `https://portswigger.net/burp/eula`; GitHub Releases limits: `https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases`) and does not constitute legal advice.



