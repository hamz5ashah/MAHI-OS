#!/usr/bin/env python3
"""
Pure-Python unit tests for scripts/smoke_harness.py (fast, no QEMU required).

Proves:
  1. Legacy find(start_marker) extraction fails on a TTY-echoed serial buffer
     (corrupting captured body with the echoed command text and allowing
     vacuous `"ur" in "--current"` substring matches).
  2. New runtime-constructed printf markers + line-anchored LAST-marker parsing
     cleanly ignore echoed commands, ANSI escape codes, and line wraps.
  3. Every computed-token assertion rejects echoed-command-only output and
     accepts genuine guest execution output.
  4. Failure diagnostics include rc values, user/home context, output tails,
     and ~/.config/mahi/lang.env contents on language failure.
  5. Post-login checks never short-circuit on earlier failures, and JSON
     summary serialization matches the machine-readable schema.
"""
from __future__ import annotations

import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

import smoke_harness as sh  # noqa: E402


def legacy_extract_first_marker(segment: str, start_marker: str) -> str:
    """Reproduce the buggy pre-fix extractor from scripts/smoke-test-iso.sh."""
    idx = segment.find(start_marker)
    return segment[idx + len(start_marker) :].strip() if idx != -1 else segment.strip()


class TestSmokeHarnessEchoRegression(unittest.TestCase):
    def test_legacy_extractor_fails_on_tty_echo_while_new_extractor_passes(self) -> None:
        # 1. Demonstrate the exact failure mode observed on GitHub Actions:
        #    the guest TTY echoes the typed command containing the literal start marker.
        old_start = "__MAHI_START_LANG_CUR__"
        old_end = "__MAHI_END_LANG_CUR_RC="
        old_cmd = "mahi-lang --current && grep GTK_TEXT_DIRECTION ~/.config/mahi/lang.env"
        old_typed = f"printf '\\n{old_start}\\n'; {old_cmd}; printf '\\n{old_end}%d__\\n' $?"
        old_serial = (
            f"\x1b[1;36m└─$\x1b[0m {old_typed}\r\n"
            f"\r\n{old_start}\r\n"
            "ur\r\n"
            'export GTK_TEXT_DIRECTION="rtl"\r\n'
            f"\r\n{old_end}0__\r\n"
        )
        old_clean = sh.strip_ansi(old_serial)
        old_seg = old_clean[: old_clean.find(f"{old_end}0__")]
        legacy_body = legacy_extract_first_marker(old_seg, old_start)
        # Bug A: legacy body starts with the echoed `\\n'; mahi-lang --current ...`
        self.assertTrue(
            legacy_body.startswith("\\n';"),
            f"Expected legacy extractor to be corrupted by echoed command, got: {legacy_body!r}",
        )
        # Bug B: vacuous check `"ur" in out_cur` falsely matches `--current` even when
        # the real command output was empty or `en`!
        vacuous_only_echo = "\\n'; mahi-lang --current && grep GTK_TEXT_DIRECTION ~/.config/mahi/lang.env\nen"
        self.assertIn("ur", vacuous_only_echo)  # matches '--c[ur]rent'

        # 2. Prove the new harness is immune to both bugs:
        wrapped = sh.build_wrapped_cmd("LANG_CUR", sh.MAHI_LANG_VERIFY_CMD)
        # The typed command line NEVER contains the literal start/end markers or computed token
        self.assertNotIn(sh.start_marker_for("LANG_CUR"), wrapped)
        self.assertIsNone(sh.end_regex_for("LANG_CUR").search(wrapped))
        self.assertNotIn(sh.MAHI_LANG_EXPECTED_TOKEN, wrapped)

        # Simulate realistic serial TTY output: prompt + echoed wrapped cmd + ANSI codes + real output
        fake_serial = (
            f"\x1b[38;5;51m└─\x1b[38;5;87m$\x1b[0m {wrapped.rstrip()}\r\n"
            f"\r\n{sh.start_marker_for('LANG_CUR')}\r\n"
            "cur=ur user=mahi home=/home/mahi\r\n"
            "---LANG_ENV_BEGIN---\r\n"
            'export MAHI_LANG="ur"\r\n'
            'export LANG="ur_PK.UTF-8"\r\n'
            'export LC_MESSAGES="ur_PK.UTF-8"\r\n'
            'export GTK_TEXT_DIRECTION="rtl"\r\n'
            "---LANG_ENV_END---\r\n"
            "MAHI_LANG_OK_42\r\n"
            "\r\n__MAHI_E_LANG_CUR_RC=0__\r\n"
        )
        extracted = sh.extract_cmd_output(fake_serial, "LANG_CUR")
        self.assertIsNotNone(extracted)
        rc, body = extracted
        self.assertEqual(rc, 0)
        self.assertNotIn("printf", body)
        self.assertTrue(body.startswith("cur=ur user=mahi home=/home/mahi"))
        res = sh.evaluate_mahi_lang_check(rc_set=0, out_set="[ماہی] Switched", rc_cur=rc, out_cur=body)
        self.assertTrue(res.passed, res.detail)

    def test_extract_takes_last_line_anchored_start_marker_as_defense_in_depth(self) -> None:
        # Even if a stray literal start marker appeared on an earlier line,
        # extract_cmd_output slices from the LAST line-anchored start marker.
        start = sh.start_marker_for("DEMO")
        buf = (
            f"echo {start}\r\n"
            f"{start}\r\n"
            "stale line from earlier\r\n"
            f"{start}\r\n"
            "real output line 1\r\n"
            "MAHI_TOKEN_99\r\n"
            "__MAHI_E_DEMO_RC=0__\r\n"
        )
        parsed = sh.extract_cmd_output(buf, "DEMO")
        self.assertIsNotNone(parsed)
        rc, body = parsed
        self.assertEqual(rc, 0)
        self.assertEqual(body, "real output line 1\nMAHI_TOKEN_99")

    def test_echoed_command_alone_never_satisfies_any_computed_token_check(self) -> None:
        all_specs = (sh.AUTH_CHECK_SPEC, *sh.POST_LOGIN_TOKEN_CHECKS)
        for spec in all_specs:
            with self.subTest(check=spec.name):
                wrapped = sh.build_wrapped_cmd(spec.tag, spec.cmd)
                self.assertNotIn(spec.expected_token, wrapped)
                self.assertNotIn(sh.start_marker_for(spec.tag), wrapped)
                res = sh.evaluate_token_check(spec, rc=0, output=wrapped, context_info="user=mahi home=/home/mahi")
                self.assertFalse(res.passed, f"Echoed command must not pass {spec.name}")
                self.assertIn("token_present=False", res.detail)
                self.assertIn("user=mahi home=/home/mahi", res.detail)

        # Also verify mahi_lang_ur rejects echoed command alone
        lang_wrapped = sh.build_wrapped_cmd("LANG_CUR", sh.MAHI_LANG_VERIFY_CMD)
        res = sh.evaluate_mahi_lang_check(rc_set=0, out_set="", rc_cur=0, out_cur=lang_wrapped)
        self.assertFalse(res.passed)
        self.assertIn("token_present=False", res.detail)

    def test_mahi_lang_failure_diagnostics_include_rc_user_home_and_lang_env(self) -> None:
        bad_cur_out = (
            "cur=en user=mahi home=/home/mahi\n"
            "---LANG_ENV_BEGIN---\n"
            'export MAHI_LANG="en"\n'
            'export GTK_TEXT_DIRECTION="ltr"\n'
            "---LANG_ENV_END---\n"
        )
        res = sh.evaluate_mahi_lang_check(
            rc_set=0,
            out_set="warning: something went wrong",
            rc_cur=1,
            out_cur=bad_cur_out,
        )
        self.assertFalse(res.passed)
        self.assertIn("rc_set=0", res.detail)
        self.assertIn("rc_cur=1", res.detail)
        self.assertIn("user=mahi home=/home/mahi", res.detail)
        self.assertIn('export GTK_TEXT_DIRECTION="ltr"', res.detail)
        self.assertIn("warning: something went wrong", res.detail)

    def test_wrapped_command_executes_cleanly_in_real_posix_shell(self) -> None:
        # Execute build_wrapped_cmd in a real bash subprocess with simulated TTY echo
        # to confirm quoting and runtime printf marker construction work end-to-end.
        cmd = 'm_v="hello"; printf "%s\\n" "$m_v"; test "$m_v" = "hello" && printf "TOK_%d\\n" "$((6*7))"'
        wrapped = sh.build_wrapped_cmd("REAL_SH", cmd)
        proc = subprocess.run(["bash", "-c", wrapped], capture_output=True, text=True, check=True)
        # Prepend the raw command line as a serial TTY would echo it
        simulated_serial = f"$ {wrapped}\n{proc.stdout}"
        parsed = sh.extract_cmd_output(simulated_serial, "REAL_SH")
        self.assertIsNotNone(parsed)
        rc, body = parsed
        self.assertEqual(rc, 0)
        self.assertEqual(body, "hello\nTOK_42")
        self.assertTrue(sh.has_exact_token(body, "TOK_42"))

    def test_run_post_login_checks_never_short_circuits_and_writes_json_summary(self) -> None:
        called_tags: list[str] = []

        def fake_runner(tag: str, _cmd: str, _timeout: float) -> tuple[int, str]:
            called_tags.append(tag)
            if tag == "SUDO":
                return 1, "sudo: a password is required"
            if tag == "UFW":
                return 0, "Status: active\nDefault: deny (incoming)\nMAHI_UFW_OK_81"
            if tag == "SSH":
                return 1, "enabled=enabled active=active"
            if tag == "LANG_SET":
                return 0, "ok"
            if tag == "LANG_CUR":
                return 0, "cur=ur user=mahi home=/home/mahi\n---LANG_ENV_BEGIN---\nexport GTK_TEXT_DIRECTION=\"rtl\"\n---LANG_ENV_END---\nMAHI_LANG_OK_42"
            # Return passing tokens for the remaining specs
            for spec in sh.POST_LOGIN_TOKEN_CHECKS:
                if spec.tag == tag:
                    return 0, spec.expected_token
            return 1, "unexpected tag"

        post_results = sh.run_post_login_checks(
            runner=fake_runner,
            step_scale=1.0,
            context_info="user=mahi home=/home/mahi",
        )
        # Every single post-login check must have run despite SUDO and SSH failing
        expected_tags = [s.tag for s in sh.POST_LOGIN_TOKEN_CHECKS] + ["LANG_SET", "LANG_CUR"]
        self.assertEqual(called_tags, expected_tags)
        self.assertEqual(len(post_results), len(sh.POST_LOGIN_TOKEN_CHECKS) + 1)

        by_name = {r.name: r for r in post_results}
        self.assertFalse(by_name["live_sudo_nopasswd"].passed)
        self.assertTrue(by_name["ufw_default_deny"].passed)
        self.assertFalse(by_name["ssh_disabled"].passed)
        self.assertTrue(by_name["mahi_lang_ur"].passed)

        full_results = [
            sh.CheckResult("live_boot_login", True, "ok"),
            sh.CheckResult("mahi_auth", True, "ok"),
            *post_results,
        ]
        payload = sh.build_summary_payload(
            iso_path="./mahi.iso",
            firmware="bios",
            accelerator="tcg",
            results=full_results,
        )
        self.assertFalse(payload["overall_passed"])
        self.assertEqual(payload["failed_count"], 2)
        self.assertEqual(payload["total_count"], sh.EXPECTED_TOTAL_CHECKS)

        with tempfile.TemporaryDirectory() as td:
            out_json = Path(td) / "logs" / "smoke-summary-bios.json"
            sh.write_summary_json(out_json, payload)
            loaded = json.loads(out_json.read_text(encoding="utf-8"))
            self.assertEqual(loaded["firmware"], "bios")
            self.assertEqual(loaded["accelerator"], "tcg")
            self.assertEqual(len(loaded["checks"]), sh.EXPECTED_TOTAL_CHECKS)
            self.assertTrue(all({"name", "passed", "detail"} <= set(c.keys()) for c in loaded["checks"]))


if __name__ == "__main__":
    unittest.main(verbosity=2)
