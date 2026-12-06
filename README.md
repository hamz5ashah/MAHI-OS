# ماہی (Mahi OS)

Debian 12 (`bookworm`) `live-build` x86_64 security Linux OS project (`mahi.iso`) with dual GUI (XFCE4) + Pure CLI modes, tri-lingual English / اردو / Roman Urdu UI, Calamares installer, hardened host defaults, and a separate experimental from-scratch Rust `no_std` kernel track under `kernel/`.

- **OS Build, Testing & Usage Guide:** See [README-MAHI-OS.md](README-MAHI-OS.md)
- **Experimental Kernel Track:** `make -C kernel check` (see `kernel/docs/`)
- **Automated Repo Verification:** `python3 -m pytest tests -v` and `python3 scripts/verify-bookworm-packages.py`
