# ماہی (Mahi OS)

MAHI Desktop is a Debian 12 (Bookworm) desktop for x86_64 with English, اردو and Roman Urdu support.

| Image | Boot experience | Build command |
|---|---|---|
| `mahi-live.iso` | Try XFCE or the CLI, with optional USB persistence. No disk installer. | `sudo bash ./build.sh live` |
| `mahi-installer.iso` | Start the graphical Calamares installer. Review and confirm your disk choices before installation. | `sudo bash ./build.sh installer` |

Run `sudo bash ./build.sh` to build both images and their separate SHA256 files. The [release workflow](.github/workflows/publish-iso-release.yml) gives each image a separate page, tag and SHA256 checksum. This desktop branch excludes the security testing suite and its launchers.

- **OS Build, Testing & Usage Guide:** See [README-MAHI-OS.md](README-MAHI-OS.md)
- **Experimental Kernel Track:** `make -C kernel check` (see `kernel/docs/`)
- **Automated Repo Verification:** `python3 -m pytest tests -v` and `python3 scripts/verify-bookworm-packages.py`
