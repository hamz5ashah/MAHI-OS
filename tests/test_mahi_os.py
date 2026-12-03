#!/usr/bin/env python3
"""
Automated Verification & Unit Test Suite for the ماہی Linux OS Build Project.
Validates:
  1. Bash syntax (bash -n) on all scripts, hooks, and /usr/local/bin shell tools
  2. Python compilation (py_compile) on all Python tools and AI assistant modules
  3. JSON & XML schema validity across i18n catalogs, Firefox/Burp configs, and XFCE channels
  4. Pure logic unit tests for:
     - human_control.py (cubic Bezier curve, Fitts's law timing, overshoot, Urdu non-ASCII detection, kill-switch corner)
     - agent.py (destructive command safety guardrails, tri-lingual prompt builder, JSON action parser)
     - providers.py (payload construction for Gemini, Claude Computer Use, DeepSeek, Ollama)
     - burp-cli (scan payload builder, REST endpoint formatting, CLI subcommand parsing)
     - mahi-lang (full key parity across en.json, ur.json, roman-ur.json)
"""
from __future__ import annotations

import importlib.machinery
import importlib.util
import json
import os
import py_compile
import random
import subprocess
import sys
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ASSISTANT_DIR = ROOT / "config" / "includes.chroot" / "opt" / "mahi-assistant"
I18N_DIR = ROOT / "config" / "includes.chroot" / "opt" / "mahi-i18n"
BIN_DIR = ROOT / "config" / "includes.chroot" / "usr" / "local" / "bin"

sys.path.insert(0, str(ASSISTANT_DIR))

import agent as mahi_agent_mod
import config as mahi_config_mod
import human_control as mahi_hc_mod
import providers as mahi_prov_mod


def load_script_as_module(path: Path, name: str):
    loader = importlib.machinery.SourceFileLoader(name, str(path))
    spec = importlib.util.spec_from_loader(name, loader)
    assert spec is not None
    mod = importlib.util.module_from_spec(spec)
    loader.exec_module(mod)
    return mod


class TestSyntaxAndSchemas(unittest.TestCase):
    def test_all_bash_scripts_parse_cleanly(self) -> None:
        bash_files = [
            ROOT / "build.sh",
            ROOT / "run-qemu.sh",
            ROOT / "scripts" / "build-plymouth-from-video.sh",
            ROOT / "config" / "includes.chroot" / "etc" / "skel" / ".xinitrc",
            BIN_DIR / "mahi-mode",
            BIN_DIR / "mahi-ssh",
            BIN_DIR / "perf-mode",
            BIN_DIR / "ws-cap",
            BIN_DIR / "burpsuite-pro",
            BIN_DIR / "mahi-agent",
            BIN_DIR / "mahi-assistant-gui",
        ] + sorted((ROOT / "config" / "hooks" / "live").glob("*.hook.chroot"))

        for path in bash_files:
            with self.subTest(script=str(path.relative_to(ROOT))):
                self.assertTrue(path.exists(), f"Missing script: {path}")
                res = subprocess.run(["bash", "-n", str(path)], capture_output=True, text=True)
                self.assertEqual(res.returncode, 0, f"bash -n failed for {path}:\n{res.stderr}")

    def test_all_python_files_compile(self) -> None:
        py_files = [
            ROOT / "scripts" / "generate-default-assets.py",
            BIN_DIR / "mahi-lang",
            BIN_DIR / "burp-cli",
        ] + sorted(ASSISTANT_DIR.glob("*.py"))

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

    def test_dual_mode_grub_entries_present(self) -> None:
        grub_cfg = (ROOT / "config" / "bootloaders" / "grub-pc" / "grub.cfg").read_text(encoding="utf-8")
        for expected in (
            "ماہی Live (GUI Desktop)",
            "ماہی Live (Pure CLI / Headless)",
            "ماہی Persistent (GUI)",
            "ماہی Forensic (CLI / Read-Only)",
            "systemd.unit=graphical.target",
            "systemd.unit=multi-user.target",
        ):
            self.assertIn(expected, grub_cfg)


class TestTriLingualI18n(unittest.TestCase):
    def test_catalog_key_parity_and_rtl(self) -> None:
        en = json.loads((I18N_DIR / "en.json").read_text(encoding="utf-8"))
        ur = json.loads((I18N_DIR / "ur.json").read_text(encoding="utf-8"))
        rom = json.loads((I18N_DIR / "roman-ur.json").read_text(encoding="utf-8"))

        self.assertEqual(set(en.keys()), set(ur.keys()))
        self.assertEqual(set(en.keys()), set(rom.keys()))
        self.assertEqual(set(en["menu"].keys()), set(ur["menu"].keys()))
        self.assertEqual(set(en["cli"].keys()), set(rom["cli"].keys()))
        self.assertEqual(ur["direction"], "rtl")
        self.assertEqual(ur["locale"], "ur_PK.UTF-8")
        self.assertEqual(en["direction"], "ltr")
        self.assertEqual(rom["ibus_engine"], "m17n:ur:itrans")


class TestHumanControlLogic(unittest.TestCase):
    def test_bezier_path_endpoints_and_length(self) -> None:
        rng = random.Random(42)
        pts = mahi_hc_mod.generate_bezier_path((100, 120), (840, 520), steps=24, rng=rng)
        self.assertEqual(len(pts), 25)
        self.assertEqual(pts[0], (100, 120))
        self.assertEqual(pts[-1], (840, 520))

    def test_fitts_duration_monotonic_and_bounded(self) -> None:
        short_d = mahi_hc_mod.fitts_duration(20)
        long_d = mahi_hc_mod.fitts_duration(1200)
        self.assertLess(short_d, long_d)
        self.assertGreaterEqual(short_d, 0.09)
        self.assertLessEqual(long_d, 1.15)

    def test_overshoot_extends_beyond_target(self) -> None:
        ov = mahi_hc_mod.compute_overshoot_point((0.0, 0.0), (100.0, 0.0), 8.0)
        self.assertAlmostEqual(ov[0], 108.0, places=3)
        self.assertAlmostEqual(ov[1], 0.0, places=3)

    def test_urdu_script_detection_and_failsafe_corner(self) -> None:
        self.assertTrue(mahi_hc_mod.contains_non_ascii("سلام ماہی"))
        self.assertFalse(mahi_hc_mod.contains_non_ascii("salam mahi roman urdu"))
        self.assertTrue(mahi_hc_mod.is_in_failsafe_corner(0, 0))
        self.assertTrue(mahi_hc_mod.is_in_failsafe_corner(3, 4))
        self.assertFalse(mahi_hc_mod.is_in_failsafe_corner(200, 200))


class TestAgentAndProviders(unittest.TestCase):
    def test_destructive_command_guardrail(self) -> None:
        self.assertTrue(mahi_agent_mod.is_destructive_command("rm -rf /"))
        self.assertTrue(mahi_agent_mod.is_destructive_command("sudo dd if=/dev/zero of=/dev/sda"))
        self.assertTrue(mahi_agent_mod.is_destructive_command("mkfs.ext4 /dev/nvme0n1p1"))
        self.assertTrue(mahi_agent_mod.is_destructive_command("shutdown -h now"))
        self.assertFalse(mahi_agent_mod.is_destructive_command("nmap -sV 10.10.10.1"))
        self.assertFalse(mahi_agent_mod.is_destructive_command("ls -la /home/mahi"))

    def test_action_json_parser(self) -> None:
        fenced = 'Sure!\n```json\n{"action": "shell", "command": "whoami", "reason": "check user"}\n```'
        parsed = mahi_agent_mod.parse_action_json(fenced)
        self.assertIsNotNone(parsed)
        assert parsed is not None
        self.assertEqual(parsed["action"], "shell")
        self.assertEqual(parsed["command"], "whoami")

    def test_provider_payload_builders(self) -> None:
        msgs = [{"role": "user", "content": "scan local ports"}]
        g = mahi_prov_mod.build_gemini_payload(msgs, "sys", screenshot_b64="AAAA")
        self.assertEqual(len(g["contents"][0]["parts"]), 2)

        c = mahi_prov_mod.build_claude_payload("claude-sonnet-4-6", msgs, "sys", screenshot_b64="AAAA", enable_computer_use=True)
        self.assertEqual(c["tools"][0]["type"], "computer_20250124")

        d = mahi_prov_mod.build_deepseek_payload("deepseek-reasoner", msgs, "sys")
        self.assertNotIn("temperature", d)

        o = mahi_prov_mod.build_ollama_payload("qwen2.5-vl", msgs, "sys", screenshot_b64="AAAA")
        self.assertEqual(o["messages"][-1]["images"], ["AAAA"])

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


if __name__ == "__main__":
    unittest.main(verbosity=2)
