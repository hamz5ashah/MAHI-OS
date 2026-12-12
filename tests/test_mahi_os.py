#!/usr/bin/env python3
"""
Automated Verification & Unit Test Suite for the ماہی Debian 12 live-build OS Project.
Validates:
  1. Bash syntax (bash -n) on all scripts, hooks, and /usr/local/bin shell tools
  2. Python compilation (py_compile) on all Python tools
  3. JSON & XML schema validity across i18n catalogs, Firefox/Burp configs, and XFCE channels
  4. Strict No-AI regression gate (zero assistant/agent/LLM/OCR/automation artifacts)
  5. Live-build 1:20230502 bootloader placeholders, build.sh usage flag, and Calamares branding
  6. Bookworm package manifest & tri-lingual i18n / m17n-db consistency
  7. Hardening defaults (locked root, live-only sudo, key-only SSH, default-deny UFW)
  8. Pure logic unit tests for burp-cli and mahi-lang
"""
from __future__ import annotations

import hashlib
import importlib.machinery
import importlib.util
import json
import os
import py_compile
import re
import shutil
import stat
import subprocess
import tempfile
import unittest
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
I18N_DIR = ROOT / "config" / "includes.chroot" / "opt" / "mahi-i18n"
BIN_DIR = ROOT / "config" / "includes.chroot" / "usr" / "local" / "bin"
HOOKS_DIR = ROOT / "config" / "hooks" / "live"


def load_script_as_module(path: Path, name: str):
    loader = importlib.machinery.SourceFileLoader(name, str(path))
    spec = importlib.util.spec_from_loader(name, loader)
    assert spec is not None
    mod = importlib.util.module_from_spec(spec)
    loader.exec_module(mod)
    return mod


class TestNoAIRegression(unittest.TestCase):
    """Enforce the permanent decision: ALL AI has been removed from Mahi OS."""

    def test_no_ai_files_or_directories_exist(self) -> None:
        forbidden_paths = [
            ROOT / "config" / "includes.chroot" / "opt" / "mahi-assistant",
            HOOKS_DIR / "0300-install-phantom.hook.chroot",
            BIN_DIR / "mahi-agent",
            BIN_DIR / "mahi-assistant-gui",
            ROOT / "config" / "includes.chroot" / "usr" / "share" / "applications" / "mahi-assistant.desktop",
        ]
        for path in forbidden_paths:
            with self.subTest(forbidden=str(path.relative_to(ROOT))):
                self.assertFalse(path.exists(), f"Removed AI artifact must not exist: {path}")

    def test_no_ai_packages_in_manifest(self) -> None:
        manifest_lines = [
            l.strip()
            for l in (ROOT / "config" / "package-lists" / "mahi.list.chroot").read_text(encoding="utf-8").splitlines()
            if l.strip() and not l.strip().startswith("#")
        ]
        forbidden_pkgs = (
            "tesseract-ocr",
            "tesseract-ocr-eng",
            "tesseract-ocr-urd",
            "xdotool",
            "wmctrl",
            "scrot",
            "python3-xlib",
            "python3-rich",
            "ollama",
            "phantom",
        )
        for pkg in forbidden_pkgs:
            self.assertNotIn(pkg, manifest_lines, f"AI package must not be in manifest: {pkg}")

    def test_no_ai_references_in_os_tree(self) -> None:
        pattern = re.compile(
            r"mahi-assistant|mahi-agent|phantom|ollama|tesseract|xdotool|kill-ai"
            r"|claude-sonnet|deepseek|gemini-4|GEMINI_API_KEY|@google/genai"
            r"|MAJOR_CAPABILITY_SERVER_SIDE_GEMINI_API|ai\.studio|AI Studio|AI agent",
            re.IGNORECASE,
        )
        required_root_files = [
            ROOT / "build.sh",
            ROOT / "README.md",
            ROOT / "README-MAHI-OS.md",
            ROOT / "metadata.json",
            ROOT / "package.json",
            ROOT / ".env.example",
            ROOT / "vite.config.ts",
        ]
        for path in required_root_files:
            self.assertTrue(
                path.is_file(),
                f"Expected root file missing from scan workspace (cannot silently skip): {path.relative_to(ROOT)}",
            )

        targets = [
            *required_root_files,
            *(sorted(p for p in (ROOT / "config").rglob("*") if p.is_file())),
            *(sorted(p for p in (ROOT / "scripts").rglob("*") if p.is_file())),
        ]
        print(
            f"\n[NoAI-Scan] Scanning {len(targets)} files "
            f"(required root files: {', '.join(p.name for p in required_root_files)})"
        )
        for path in targets:
            try:
                text = path.read_text(encoding="utf-8")
            except UnicodeDecodeError:
                continue
            match = pattern.search(text)
            with self.subTest(file=str(path.relative_to(ROOT))):
                self.assertIsNone(
                    match,
                    f"Found forbidden AI reference '{match.group(0) if match else ''}' in {path.relative_to(ROOT)}",
                )


class TestSyntaxAndSchemas(unittest.TestCase):
    def test_all_bash_scripts_parse_cleanly(self) -> None:
        bash_files = [
            ROOT / "build.sh",
            ROOT / "run-qemu.sh",
            ROOT / "scripts" / "build-plymouth-from-video.sh",
            ROOT / "scripts" / "smoke-test-iso.sh",
            ROOT / "config" / "includes.chroot" / "etc" / "skel" / ".xinitrc",
            BIN_DIR / "mahi-mode",
            BIN_DIR / "mahi-ssh",
            BIN_DIR / "mahi-trust-calamares-icon",
            BIN_DIR / "perf-mode",
            BIN_DIR / "ws-cap",
            BIN_DIR / "burpsuite-pro",
        ] + sorted(HOOKS_DIR.glob("*.hook.chroot"))

        for path in bash_files:
            with self.subTest(script=str(path.relative_to(ROOT))):
                self.assertTrue(path.exists(), f"Missing script: {path}")
                res = subprocess.run(["bash", "-n", str(path)], capture_output=True, text=True)
                self.assertEqual(res.returncode, 0, f"bash -n failed for {path}:\n{res.stderr}")

    def test_all_python_files_compile(self) -> None:
        py_files = [
            ROOT / "scripts" / "analyze-iso-size.py",
            ROOT / "scripts" / "generate-default-assets.py",
            ROOT / "scripts" / "smoke_harness.py",
            ROOT / "scripts" / "verify-bookworm-packages.py",
            BIN_DIR / "mahi-lang",
            BIN_DIR / "burp-cli",
        ]
        for path in py_files:
            with self.subTest(py=str(path.relative_to(ROOT))):
                self.assertTrue(path.exists(), f"Missing python file: {path}")
                py_compile.compile(str(path), doraise=True)

    def test_all_json_files_valid(self) -> None:
        json_files = [
            I18N_DIR / "en.json",
            I18N_DIR / "ur.json",
            I18N_DIR / "roman-ur.json",
            ROOT / "config" / "includes.chroot" / "etc" / "firefox-esr" / "policies" / "policies.json",
            ROOT / "config" / "includes.chroot" / "etc" / "skel" / ".BurpSuite" / "UserConfigPro.json",
            ROOT / "config" / "includes.chroot" / "etc" / "skel" / ".config" / "fastfetch" / "config.jsonc",
        ]
        for path in json_files:
            with self.subTest(json_file=str(path.relative_to(ROOT))):
                data = json.loads(path.read_text(encoding="utf-8"))
                self.assertIsInstance(data, dict)

    def test_all_xml_files_valid(self) -> None:
        xml_files = [
            ROOT / "config" / "includes.chroot" / "etc" / "fonts" / "local.conf",
        ] + sorted(
            (ROOT / "config" / "includes.chroot" / "etc" / "skel" / ".config" / "xfce4" / "xfconf" / "xfce-perchannel-xml").glob("*.xml")
        )
        self.assertGreaterEqual(len(xml_files), 6)
        for path in xml_files:
            with self.subTest(xml_file=str(path.relative_to(ROOT))):
                tree = ET.parse(str(path))
                self.assertIsNotNone(tree.getroot())

    def test_strict_os_branding_without_os_suffix(self) -> None:
        os_rel = (ROOT / "config" / "includes.chroot" / "etc" / "os-release").read_text(encoding="utf-8")
        self.assertIn('NAME="ماہی"', os_rel)
        self.assertIn('PRETTY_NAME="ماہی"', os_rel)
        self.assertNotIn("ماہی OS", os_rel)

    def test_build_sh_uses_lb_config_usage(self) -> None:
        build_sh = (ROOT / "build.sh").read_text(encoding="utf-8")
        self.assertIn("lb config --usage", build_sh)
        self.assertNotIn("lb config --help", build_sh)

    def test_bootloaders_use_live_build_placeholders(self) -> None:
        # Debian 12 shares grub-pc/grub.cfg across BIOS and UEFI.
        grub = (ROOT / "config/bootloaders/grub-pc/grub.cfg").read_text(encoding="ascii")
        for line in ('if [ "${grub_platform}" = "efi" ]', "insmod gfxmenu",
                     "loadfont /boot/grub/theme/mahi.pf2", "terminal_input --append serial",
                     "serial --unit=0 --speed=115200", "source /boot/grub/edition.cfg"):
            self.assertIn(line, grub)
        self.assertLess(grub.index("terminal_output gfxterm"), grub.index("terminal_output --append serial"))
        live = (ROOT / "config/editions/live.cfg").read_text(encoding="ascii")
        installer = (ROOT / "config/editions/installer.cfg").read_text(encoding="ascii")
        for cfg, count in ((live, 4), (installer, 1)):
            self.assertEqual(cfg.count("menuentry "), count)
            self.assertEqual(cfg.count("linux @KERNEL_LIVE@"), count)
            self.assertEqual(cfg.count("initrd @INITRD_LIVE@"), count)
            self.assertEqual(cfg.count("findiso=${iso_path}"), count)
            self.assertIn("systemd.unit=graphical.target", cfg)
            self.assertNotIn("?", cfg)
        self.assertIn("MAHI Live (GUI Desktop)", live)
        self.assertIn("Pure CLI / Headless", live.split("menuentry ")[2])
        self.assertIn("systemd.unit=multi-user.target", live)
        self.assertNotIn("mahi.installer", live)
        self.assertIn("mahi.installer=1", installer)
        self.assertNotIn("MAHI Live", installer)
        iso_cfg = (ROOT / "config/bootloaders/isolinux/live.cfg.in").read_text(encoding="ascii")
        self.assertIn("linux @LINUX@", iso_cfg)
        self.assertIn("initrd @INITRD@", iso_cfg)

    def test_calamares_dynamic_branding_and_no_duplicate_desktop_files(self) -> None:
        self.assertFalse(
            (ROOT / "config" / "includes.chroot" / "usr" / "share" / "applications" / "calamares-install-debian.desktop").exists()
        )
        self.assertFalse(
            (ROOT / "config" / "includes.chroot" / "etc" / "skel" / "Desktop" / "calamares-install-debian.desktop").exists()
        )
        hook = (HOOKS_DIR / "0400-calamares-branding.hook.chroot").read_text(encoding="utf-8")
        self.assertIn("/etc/calamares/branding", hook)
        self.assertIn("branding.desc", hook)
        self.assertIn("bootloaderEntryName", hook)
        self.assertIn("productWelcome", hook)
        self.assertIn("/usr/share/applications/install-debian.desktop", hook)
        self.assertIn("/etc/calamares/modules/removeuser.conf", hook)
        self.assertIn("username: mahi", hook)

        # Verify Hook 0400's settings.conf patcher inserts `- removeuser` ONLY under `- exec:`,
        # never under `- show:` (regression test against Debian bookworm's calamares-settings-debian).
        py_blocks = re.findall(r"<<'PYEOF'[^\n]*\n(.*?)\nPYEOF", hook, re.S)
        self.assertEqual(len(py_blocks), 4)
        settings_py = py_blocks[2]
        users_py = py_blocks[3]
        sample_settings = (
            "sequence:\n"
            "- show:\n"
            "  - welcome\n"
            "  - users\n"
            "  - summary\n"
            "- exec:\n"
            "  - unpackfs\n"
            "  - localecfg\n"
            "  - users\n"
            "  - displaymanager\n"
            "- show:\n"
            "  - finished\n"
        )
        with tempfile.TemporaryDirectory() as td:
            cfg = Path(td) / "settings.conf"
            cfg.write_text(sample_settings, encoding="utf-8")
            res = subprocess.run(["python3", "-c", settings_py, str(cfg)], capture_output=True, text=True)
            self.assertEqual(res.returncode, 0, res.stderr)
            patched = cfg.read_text(encoding="utf-8")
            show_block = patched.split("- show:")[1].split("- exec:")[0]
            exec_block = patched.split("- exec:")[1].split("- show:")[0]
            self.assertNotIn("removeuser", show_block)
            self.assertIn("  - removeuser\n  - users\n", exec_block)

            # Verify Hook 0400's users.conf patcher preserves 4-space indentation,
            # adds wireshark and docker idempotently, and fails soft on unexpected layouts.
            sample_users = (
                "---\n"
                "userGroup:       users\n"
                "defaultGroups:\n"
                "    - cdrom\n"
                "    - sudo\n"
                "    - bluetooth\n"
                "autologinGroup:  autologin\n"
                "sudoersGroup:    sudo\n"
                "setRootPassword: false\n"
            )
            users_cfg = Path(td) / "users.conf"
            users_cfg.write_text(sample_users, encoding="utf-8")
            res_u1 = subprocess.run(
                ["python3", "-c", users_py, str(users_cfg), "wireshark", "docker"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(res_u1.returncode, 0, res_u1.stderr)
            after_first = users_cfg.read_text(encoding="utf-8")
            self.assertIn("    - bluetooth\n    - wireshark\n    - docker\nautologinGroup:", after_first)

            # Second run must be byte-for-byte idempotent (no duplicate groups)
            res_u2 = subprocess.run(
                ["python3", "-c", users_py, str(users_cfg), "wireshark", "docker"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(res_u2.returncode, 0, res_u2.stderr)
            self.assertEqual(users_cfg.read_text(encoding="utf-8"), after_first)

            # Fail-soft on unexpected inline YAML layout
            inline_users = "---\ndefaultGroups: [cdrom, sudo]\n"
            weird_cfg = Path(td) / "users-inline.conf"
            weird_cfg.write_text(inline_users, encoding="utf-8")
            res_u3 = subprocess.run(
                ["python3", "-c", users_py, str(weird_cfg), "wireshark", "docker"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(res_u3.returncode, 0, res_u3.stderr)
            self.assertEqual(weird_cfg.read_text(encoding="utf-8"), inline_users)

    def test_xfce_calamares_desktop_icon_trust_helper(self) -> None:
        helper = BIN_DIR / "mahi-trust-calamares-icon"
        autostart = ROOT / "config" / "includes.chroot" / "etc" / "xdg" / "autostart" / "mahi-trust-calamares-icon.desktop"
        self.assertTrue(helper.is_file())
        self.assertTrue(autostart.is_file())
        autostart_text = autostart.read_text(encoding="utf-8")
        self.assertIn("OnlyShowIn=XFCE;", autostart_text)
        self.assertIn("Exec=/usr/local/bin/mahi-trust-calamares-icon --wait", autostart_text)

        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            desktop_dir = tmp / "Desktop"
            desktop_dir.mkdir()

            # 1. Missing ~/Desktop/install-debian.desktop -> clean no-op exit 0
            res_noop = subprocess.run(
                ["bash", str(helper), "--desktop-dir", str(desktop_dir)],
                capture_output=True,
                text=True,
            )
            self.assertEqual(res_noop.returncode, 0, res_noop.stderr)

            # Create sample install-debian.desktop
            target = desktop_dir / "install-debian.desktop"
            content = "[Desktop Entry]\nType=Application\nName=Install ماہی\nExec=install-debian\n"
            target.write_text(content, encoding="utf-8")
            target.chmod(0o644)
            expected_sha = hashlib.sha256(target.read_bytes()).hexdigest()

            # 2. Stub gio in PATH -> sets trusted=true and sha256 checksum, then idempotent on 2nd run
            fake_bin = tmp / "bin"
            fake_bin.mkdir()
            gio_log = tmp / "gio.log"
            gio_state = tmp / "gio.state"
            stub_gio = fake_bin / "gio"
            stub_gio.write_text(
                "#!/usr/bin/env bash\n"
                f"LOG={str(gio_log)!r}\n"
                f"STATE={str(gio_state)!r}\n"
                'if [[ "$1" == "info" ]]; then\n'
                '  [[ -f "$STATE" ]] && cat "$STATE"\n'
                "  exit 0\n"
                "fi\n"
                'if [[ "$1" == "set" ]]; then\n'
                '  echo "$*" >> "$LOG"\n'
                '  # args: set --type=string <path> <key> <value>\n'
                '  printf "  %s: %s\\n" "$4" "$5" >> "$STATE"\n'
                "  exit 0\n"
                "fi\n"
                "exit 0\n",
                encoding="utf-8",
            )
            stub_gio.chmod(0o755)
            env_with_gio = dict(os.environ)
            env_with_gio["PATH"] = f"{fake_bin}:{os.environ.get('PATH', '/usr/bin:/bin')}"

            res_first = subprocess.run(
                ["bash", str(helper), "--desktop-dir", str(desktop_dir)],
                capture_output=True,
                text=True,
                env=env_with_gio,
            )
            self.assertEqual(res_first.returncode, 0, res_first.stderr)
            self.assertTrue(bool(target.stat().st_mode & stat.S_IXUSR))
            logged = gio_log.read_text(encoding="utf-8").splitlines()
            self.assertEqual(len(logged), 2)
            self.assertIn("metadata::trusted true", logged[0])
            self.assertIn(f"metadata::xfce-exe-checksum {expected_sha}", logged[1])

            # Second run must see matching metadata via gio info and make 0 new gio set calls
            res_second = subprocess.run(
                ["bash", str(helper), "--desktop-dir", str(desktop_dir)],
                capture_output=True,
                text=True,
                env=env_with_gio,
            )
            self.assertEqual(res_second.returncode, 0, res_second.stderr)
            self.assertEqual(len(gio_log.read_text(encoding="utf-8").splitlines()), 2)

            # 3. Safe when gio is missing from PATH
            no_gio_bin = tmp / "no-gio-bin"
            no_gio_bin.mkdir()
            for tool in ("bash", "chmod", "sha256sum", "awk", "touch", "sleep", "seq"):
                src = shutil.which(tool)
                if src:
                    (no_gio_bin / tool).symlink_to(src)
            env_no_gio = {"HOME": str(tmp), "PATH": str(no_gio_bin)}
            res_no_gio = subprocess.run(
                ["bash", str(helper), "--desktop-dir", str(desktop_dir)],
                capture_output=True,
                text=True,
                env=env_no_gio,
            )
            self.assertEqual(res_no_gio.returncode, 0, res_no_gio.stderr)

    def test_smoke_test_iso_script_checks_all_runtime_assertions(self) -> None:
        smoke = (ROOT / "scripts" / "smoke-test-iso.sh").read_text(encoding="utf-8")
        harness = (ROOT / "scripts" / "smoke_harness.py").read_text(encoding="utf-8")
        combined = smoke + "\n" + harness
        for expected in (
            "mahi login:",
            "--summary",
            "sudo -n true",
            "ufw status verbose",
            "systemctl is-enabled ssh.service",
            "passwd -S root",
            "mahi-lang --set ur",
            "50-mahi-hardening.conf",
            "live_without_installer",
            "MahiAbyssal.colorscheme",
            "mahi-trust-calamares-icon.desktop",
            "plymouth-set-default-theme",
            "autologin-user=mahi",
        ):
            self.assertIn(expected, combined)
        # Verify --help exits 0 cleanly without requiring an ISO
        res = subprocess.run(["bash", str(ROOT / "scripts" / "smoke-test-iso.sh"), "--help"], capture_output=True, text=True)
        self.assertEqual(res.returncode, 0, res.stderr)
        # Verify missing ISO fails cleanly with exit code 1
        res_missing = subprocess.run(
            ["bash", str(ROOT / "scripts" / "smoke-test-iso.sh"), "--iso", "/nonexistent/mahi.iso"],
            capture_output=True,
            text=True,
        )
        self.assertEqual(res_missing.returncode, 1)

    def test_bookworm_manifest_packages_and_no_duplicates(self) -> None:
        manifest_lines = [
            l.strip()
            for l in (ROOT / "config" / "package-lists" / "mahi.list.chroot").read_text(encoding="utf-8").splitlines()
            if l.strip() and not l.strip().startswith("#")
        ]
        for bad in ("fastfetch", "openjdk-21-jre", "radare2", "fonts-noto-nastaliq-urdu"):
            self.assertNotIn(bad, manifest_lines)
        for good in ("neofetch", "openjdk-17-jre", "fonts-noto-core", "x11-xkb-utils", "open-vm-tools-desktop", "ufw"):
            self.assertIn(good, manifest_lines)
        self.assertEqual(len(manifest_lines), len(set(manifest_lines)), "Duplicate package entry in mahi.list.chroot")

    def test_cleanup_hook_preserves_copyright_and_trilingual_locales(self) -> None:
        hook_path = HOOKS_DIR / "9900-cleanup-iso-size.hook.chroot"
        self.assertTrue(hook_path.is_file(), "Missing safe ISO cleanup hook 9900")
        hook = hook_path.read_text(encoding="utf-8")
        self.assertIn("apt-get clean", hook)
        self.assertIn("! -name 'copyright'", hook)
        self.assertIn("en|en_*|en@*|ur|ur_*|ur@*|C|C.UTF-8|POSIX|locale.alias", hook)
        self.assertIn("rm -f /opt/burpsuite-pro/*.jar", hook)


class TestTriLingualI18n(unittest.TestCase):
    def test_catalog_key_parity_rtl_and_bookworm_m17n(self) -> None:
        en = json.loads((I18N_DIR / "en.json").read_text(encoding="utf-8"))
        ur = json.loads((I18N_DIR / "ur.json").read_text(encoding="utf-8"))
        rom = json.loads((I18N_DIR / "roman-ur.json").read_text(encoding="utf-8"))

        self.assertEqual(set(en.keys()), set(ur.keys()))
        self.assertEqual(set(en.keys()), set(rom.keys()))
        self.assertEqual(set(en["menu"].keys()), set(ur["menu"].keys()))
        self.assertEqual(set(en["menu"].keys()), set(rom["menu"].keys()))
        self.assertEqual(set(en["cli"].keys()), set(ur["cli"].keys()))
        self.assertEqual(set(en["cli"].keys()), set(rom["cli"].keys()))
        self.assertIn("installer_title", en["menu"])
        self.assertNotIn("assistant_title", en["menu"])
        self.assertEqual(ur["direction"], "rtl")
        self.assertEqual(ur["locale"], "ur_PK.UTF-8")
        self.assertEqual(ur["ibus_engine"], "xkb:pk:urd-phonetic:urd")
        self.assertEqual(en["direction"], "ltr")
        # Debian 12 bookworm m17n-db (1.8.0-5) ships only single-key ur-phonetic.mim,
        # not multi-word transliteration; Roman Urdu keeps Latin typing active by default.
        self.assertEqual(rom["ibus_engine"], "xkb:us::eng")

        hook_text = (HOOKS_DIR / "0040-locales-urdu.hook.chroot").read_text(encoding="utf-8")
        self.assertNotIn("m17n:ur:itrans", hook_text)
        self.assertNotIn("preload-engines", hook_text)
        self.assertIn('XKBLAYOUT="us,pk"', hook_text)
        self.assertIn("grp:alt_shift_toggle", hook_text)

    def test_mahi_lang_desktop_localization_uses_install_debian(self) -> None:
        mahi_lang_mod = load_script_as_module(BIN_DIR / "mahi-lang", "mahi_lang_mod")
        ur_cat = mahi_lang_mod.load_catalog("ur", i18n_dir=I18N_DIR)
        self.assertEqual(ur_cat["code"], "ur")

        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            desktop_dir = tmp / "Desktop"
            desktop_dir.mkdir()
            (desktop_dir / "install-debian.desktop").write_text("[Desktop Entry]\nName=Install Debian\n", encoding="utf-8")
            mahi_lang_mod.update_user_desktop_entries(ur_cat, home_dir=tmp)
            apps_dir = tmp / ".local" / "share" / "applications"
            installer_app = apps_dir / "install-debian.desktop"
            self.assertTrue(installer_app.exists())
            self.assertFalse((apps_dir / "mahi-assistant.desktop").exists())
            app_text = installer_app.read_text(encoding="utf-8")
            self.assertIn("ماہی انسٹال کریں", app_text)
            self.assertIn("Exec=install-debian", app_text)
            self.assertIn("ماہی انسٹال کریں", (desktop_dir / "install-debian.desktop").read_text(encoding="utf-8"))


class TestHardeningDefaults(unittest.TestCase):
    def test_hook_0010_locks_root_and_avoids_permanent_nopasswd_sudo(self) -> None:
        hook = (HOOKS_DIR / "0010-mahi-branding-user.hook.chroot").read_text(encoding="utf-8")
        self.assertIn("passwd -l root", hook)
        self.assertNotIn("root:mahi", hook)
        self.assertNotIn("NOPASSWD: ALL\nEOF", hook)
        self.assertIn("rm -f /etc/sudoers.d/mahi", hook)
        self.assertIn("systemctl disable ssh.service", hook)

    def test_sshd_hardening_dropin_and_mahi_ssh_override_order(self) -> None:
        sshd_dropin = (
            ROOT / "config" / "includes.chroot" / "etc" / "ssh" / "sshd_config.d" / "50-mahi-hardening.conf"
        ).read_text(encoding="utf-8")
        for directive in (
            "PermitRootLogin no",
            "PasswordAuthentication no",
            "KbdInteractiveAuthentication no",
            "PermitEmptyPasswords no",
            "X11Forwarding no",
            "MaxAuthTries 3",
        ):
            self.assertIn(directive, sshd_dropin)
        self.assertNotIn("AllowUsers mahi", sshd_dropin)

        mahi_ssh = (BIN_DIR / "mahi-ssh").read_text(encoding="utf-8")
        # OpenSSH uses first-match-wins, so password opt-in must sort before 50-mahi-hardening.conf
        self.assertIn("10-mahi-allow-password.conf", mahi_ssh)
        self.assertIn("ufw limit 22/tcp", mahi_ssh)
        self.assertIn("ufw --force delete limit 22/tcp", mahi_ssh)

    def test_ufw_firewall_hook_configured_default_deny(self) -> None:
        hook = (HOOKS_DIR / "0150-hardening-firewall.hook.chroot").read_text(encoding="utf-8")
        self.assertIn('DEFAULT_INPUT_POLICY="DROP"', hook)
        self.assertIn('DEFAULT_OUTPUT_POLICY="ACCEPT"', hook)
        self.assertIn('DEFAULT_FORWARD_POLICY="DROP"', hook)
        self.assertIn("ENABLED=yes", hook)
        self.assertIn("systemctl enable ufw.service", hook)


class TestBurpCliHelpers(unittest.TestCase):
    def test_burp_cli_helpers(self) -> None:
        burp_mod = load_script_as_module(BIN_DIR / "burp-cli", "burp_cli_mod")
        self.assertEqual(
            burp_mod.api_endpoint("http://127.0.0.1:1337/", "v0.1/scan", "secret"),
            "http://127.0.0.1:1337/secret/v0.1/scan",
        )
        payload = burp_mod.build_scan_payload("https://example.local", "Audit checks - all")
        self.assertEqual(payload["urls"], ["https://example.local"])
        self.assertEqual(payload["scan_configurations"][0]["name"], "Audit checks - all")

        parser = burp_mod.build_parser()
        ns = parser.parse_args(["proxy", "--port", "8080", "--upstream", "127.0.0.1:8081"])
        self.assertEqual(ns.command, "proxy")
        self.assertEqual(ns.port, 8080)
        self.assertEqual(ns.upstream, "127.0.0.1:8081")

        ns_inst = parser.parse_args(["install-jar", "/tmp/burpsuite_pro.jar"])
        self.assertEqual(ns_inst.command, "install-jar")
        self.assertEqual(ns_inst.jar_path, "/tmp/burpsuite_pro.jar")

    def test_burp_install_jar_validation_and_permissions(self) -> None:
        burp_mod = load_script_as_module(BIN_DIR / "burp-cli", "burp_cli_install_mod")
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            dest = tmp / "opt" / "burpsuite-pro" / "burpsuite_pro.jar"

            # 1. Missing source file -> FileNotFoundError
            with self.assertRaises(FileNotFoundError):
                burp_mod.install_jar_file(tmp / "does-not-exist.jar", dest=dest)

            # 2. Non-ZIP file -> ValueError
            bad_txt = tmp / "fake.jar"
            bad_txt.write_text("not a zip archive", encoding="utf-8")
            with self.assertRaises(ValueError):
                burp_mod.install_jar_file(bad_txt, dest=dest)

            # 3. Empty ZIP archive -> ValueError
            empty_zip = tmp / "empty.jar"
            with zipfile.ZipFile(empty_zip, "w"):
                pass
            with self.assertRaises(ValueError):
                burp_mod.install_jar_file(empty_zip, dest=dest)

            # 4. Valid ZIP/JAR archive -> installed atomically with mode 0644
            valid_jar = tmp / "valid_burp.jar"
            with zipfile.ZipFile(valid_jar, "w") as zf:
                zf.writestr("META-INF/MANIFEST.MF", "Manifest-Version: 1.0\n")
            installed = burp_mod.install_jar_file(valid_jar, dest=dest)
            self.assertEqual(installed, dest)
            self.assertTrue(dest.is_file())
            self.assertEqual(dest.read_bytes(), valid_jar.read_bytes())
            self.assertEqual(stat.S_IMODE(dest.stat().st_mode), 0o644)

    def test_burp_missing_jar_trilingual_messages_and_launchers(self) -> None:
        burp_mod = load_script_as_module(BIN_DIR / "burp-cli", "burp_cli_i18n_mod")
        expected_titles = {
            "en": "Burp Suite Professional JAR Not Installed",
            "ur": "برپ سوٹ پروفیشنل JAR انسٹال نہیں ہے",
            "roman-ur": "Burp Suite Professional JAR Install Nahi Hai",
        }
        for code, title in expected_titles.items():
            with self.subTest(lang=code):
                msg = burp_mod.format_missing_jar_message(
                    jar_path=Path("/opt/burpsuite-pro/burpsuite_pro.jar"),
                    lang_code=code,
                    i18n_dir=I18N_DIR,
                )
                self.assertIn(title, msg)
                self.assertIn("sudo burp-cli install-jar", msg)

        with tempfile.TemporaryDirectory() as td:
            missing_jar = Path(td) / "missing-burpsuite_pro.jar"
            env_ur = dict(os.environ)
            env_ur.update(
                {
                    "BURP_PRO_JAR": str(missing_jar),
                    "MAHI_I18N_DIR": str(I18N_DIR),
                    "MAHI_LANG": "ur",
                    "DISPLAY": "",
                }
            )
            res_sh = subprocess.run(
                ["bash", str(BIN_DIR / "burpsuite-pro")],
                capture_output=True,
                text=True,
                env=env_ur,
            )
            self.assertEqual(res_sh.returncode, 1)
            self.assertIn(expected_titles["ur"], res_sh.stderr)
            self.assertIn("sudo burp-cli install-jar", res_sh.stderr)

            env_rom = dict(env_ur)
            env_rom["MAHI_LANG"] = "roman-ur"
            res_cli = subprocess.run(
                ["python3", str(BIN_DIR / "burp-cli"), "gui"],
                capture_output=True,
                text=True,
                env=env_rom,
            )
            self.assertEqual(res_cli.returncode, 1)
            self.assertIn(expected_titles["roman-ur"], res_cli.stderr)
            self.assertIn("sudo burp-cli install-jar", res_cli.stderr)


class TestRepoHygiene(unittest.TestCase):
    """Guard against BOM corruption in git metadata and accidental build-artifact commits."""

    def test_gitignore_and_gitattributes_have_no_bom_and_use_lf(self) -> None:
        bom = b"\xef\xbb\xbf"
        for name in (".gitignore", ".gitattributes"):
            path = ROOT / name
            with self.subTest(file=name):
                self.assertTrue(path.is_file(), f"Missing required repo file: {name}")
                raw = path.read_bytes()
                self.assertFalse(raw.startswith(bom), f"{name} must not start with a UTF-8 BOM")
                self.assertNotIn(b"\r\n", raw, f"{name} must use LF line endings, not CRLF")

        attrs_lines = [
            line.strip()
            for line in (ROOT / ".gitattributes").read_text(encoding="utf-8").splitlines()
            if line.strip() and not line.strip().startswith("#")
        ]
        for rule in (
            "* text=auto",
            "*.sh text eol=lf",
            "*.hook.chroot text eol=lf",
            "config/includes.chroot/usr/local/bin/* text eol=lf",
        ):
            self.assertIn(rule, attrs_lines)

    def test_gitignore_contains_required_ignore_entries(self) -> None:
        entries = {
            line.strip()
            for line in (ROOT / ".gitignore").read_text(encoding="utf-8").splitlines()
            if line.strip() and not line.strip().startswith("#")
        }
        required = (
            "target/",
            "kernel/target/",
            "kernel/build/",
            ".pytest_cache/",
            "__pycache__/",
            "*.pyc",
            "*.iso",
            "*.img",
            "burpsuite_pro.jar",
            "assets/*.jar",
            "logs/",
            "binary/",
            "chroot/",
            "cache/",
            ".build/",
        )
        for entry in required:
            with self.subTest(ignore_entry=entry):
                self.assertIn(entry, entries, f"Required ignore entry missing from .gitignore: {entry}")

        # Verify shipped assets under assets/ do not collide with *.iso or *.img ignore rules
        assets_dir = ROOT / "assets"
        if assets_dir.is_dir():
            for asset in assets_dir.rglob("*"):
                if asset.is_file():
                    self.assertNotIn(
                        asset.suffix.lower(),
                        {".iso", ".img"},
                        f"Shipped asset collides with .gitignore rule: {asset.relative_to(ROOT)}",
                    )

    def test_no_proprietary_burp_download_or_bundled_jars(self) -> None:
        hook_0200 = (HOOKS_DIR / "0200-install-burp-pro.hook.chroot").read_text(encoding="utf-8")
        self.assertIsNone(
            re.search(r"https?://", hook_0200, re.IGNORECASE),
            "Hook 0200 must never contain any download URL",
        )
        for forbidden in ("curl ", "wget ", "portswigger-cdn", "download?product=pro"):
            self.assertNotIn(
                forbidden,
                hook_0200.lower(),
                f"Hook 0200 must not download proprietary software (found {forbidden!r})",
            )
        self.assertIn('rm -f "${BURP_DIR}"/*.jar', hook_0200)

        build_sh = (ROOT / "build.sh").read_text(encoding="utf-8")
        self.assertNotIn("cp -f assets/burpsuite_pro.jar", build_sh)
        self.assertNotIn('cp -f "${PROJECT_ROOT}/assets/burpsuite_pro.jar"', build_sh)
        self.assertIn('rm -f "${MAHI_CONFIG_DIR}/includes.chroot/opt/burpsuite-pro/"*.jar', build_sh)

        # Ensure zero *.jar files exist anywhere in the OS tree (no .git dependency)
        skip_dirs = {"node_modules", ".git", "target", ".pytest_cache", "__pycache__"}
        found_jars: list[str] = []
        for dirpath, dirnames, filenames in os.walk(ROOT):
            dirnames[:] = [d for d in dirnames if d not in skip_dirs]
            for fname in filenames:
                if fname.lower().endswith(".jar"):
                    found_jars.append(str(Path(dirpath, fname).relative_to(ROOT)))
        self.assertEqual(
            found_jars,
            [],
            f"Proprietary or stray JAR files must never exist in the OS tree: {found_jars}",
        )

    def test_publish_iso_release_workflow_is_draft_by_default_and_safe(self) -> None:
        wf_path = ROOT / ".github" / "workflows" / "publish-iso-release.yml"
        self.assertTrue(wf_path.is_file(), "Missing .github/workflows/publish-iso-release.yml")
        text = wf_path.read_text(encoding="utf-8")
        self.assertIn("workflow_dispatch:", text)
        self.assertIn("publish_public:", text)
        self.assertIn("default: false", text)
        self.assertIn("--draft", text)
        self.assertIn("contents: read", text)
        self.assertIn("contents: write", text)
        self.assertIn("actions: read", text)
        self.assertIn("split -b 1900M", text)
        self.assertIn("2 * 1024 * 1024 * 1024", text)
        # Ensure workflow_dispatch inputs are never interpolated directly into shell run blocks
        run_section = text.split("run: |", 1)[1]
        self.assertNotIn("${{ inputs.", run_section)


if __name__ == "__main__":
    unittest.main(verbosity=2)
