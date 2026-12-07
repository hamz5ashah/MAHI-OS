#!/usr/bin/env python3
"""
Pure-Python parsing, computed-token evaluation, diagnostics, and JSON summary
helpers for the ماہی headless QEMU ISO smoke test (scripts/smoke-test-iso.sh).

Design notes:
  1. Guest serial TTYs echo typed command lines before running them. To ensure
     echoed commands can NEVER match output delimiters or assertions:
       - build_wrapped_cmd() constructs start/end markers at runtime inside the
         guest using printf format arguments ('__MAHI_S_' + '<TAG>__' and
         '__MAHI_E_' + '<TAG>_RC=' + $?) so the literal marker strings never
         appear in the typed/echoed command line.
       - extract_cmd_output() matches line-anchored markers (^...$) and takes
         the LAST start marker before the end marker as defense-in-depth.
       - Every assertion evaluates inside the guest and prints a computed
         arithmetic token (e.g. $((6*7)) -> 42) that cannot appear in the
         echoed command text.
  2. All post-login checks run unconditionally so every failing check is
     reported in one pass alongside a machine-readable JSON summary.
"""
from __future__ import annotations

import json
import re
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Callable

ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b[@-Z\\-_]")

START_PREFIX = "__MAHI_S_"
END_PREFIX = "__MAHI_E_"


@dataclass(frozen=True)
class CheckResult:
    name: str
    passed: bool
    detail: str


@dataclass(frozen=True)
class TokenCheckSpec:
    name: str
    tag: str
    cmd: str
    expected_token: str
    step_timeout: float = 20.0
    pass_detail: str = ""


def strip_ansi(text: str) -> str:
    """Remove ANSI/VT100 escape sequences and CR characters."""
    return ANSI_RE.sub("", text).replace("\r", "")


def start_marker_for(tag: str) -> str:
    return f"{START_PREFIX}{tag}__"


def end_regex_for(tag: str) -> re.Pattern[str]:
    return re.compile(
        rf"^{re.escape(END_PREFIX)}{re.escape(tag)}_RC=(\d+)__$",
        re.MULTILINE,
    )


def build_wrapped_cmd(tag: str, cmd: str) -> str:
    """Wrap a guest shell command with runtime-constructed start/end markers.

    Because the marker prefixes and suffixes are passed as separate printf
    arguments, the literal start/end marker strings never appear in the typed
    command line echoed back by the guest serial TTY.
    """
    return (
        f"printf '\\n%s%s\\n' '{START_PREFIX}' '{tag}__'; "
        f"{cmd}; "
        f"printf '\\n%s%s%d__\\n' '{END_PREFIX}' '{tag}_RC=' $?\n"
    )


def extract_cmd_output(buffer_slice: str, tag: str) -> tuple[int, str] | None:
    """Extract (rc, body) from a serial capture slice for a wrapped command.

    Matches the line-anchored end marker and slices from the LAST line-anchored
    start marker preceding it, so any echoed command text or prior prompts
    cannot corrupt the extracted command body.
    """
    clean = strip_ansi(buffer_slice)
    end_match = end_regex_for(tag).search(clean)
    if not end_match:
        return None
    rc = int(end_match.group(1))
    before_end = clean[: end_match.start()]
    start_re = re.compile(rf"^{re.escape(start_marker_for(tag))}$", re.MULTILINE)
    start_matches = list(start_re.finditer(before_end))
    if start_matches:
        body = before_end[start_matches[-1].end() :]
    else:
        body = before_end
    return rc, body.strip()


def has_exact_token(output: str, token: str) -> bool:
    """Return True iff token appears as an exact standalone line in output."""
    return re.search(rf"^{re.escape(token)}$", output, re.MULTILINE) is not None


def tail_snippet(text: str, max_lines: int = 8, max_chars: int = 320) -> str:
    """Compact tail of command output for single-line failure diagnostics."""
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    joined = " | ".join(lines[-max_lines:])
    if len(joined) > max_chars:
        return "..." + joined[-(max_chars - 3) :]
    return joined


def evaluate_token_check(
    spec: TokenCheckSpec,
    rc: int,
    output: str,
    context_info: str = "",
) -> CheckResult:
    """Evaluate a computed-token check and produce concise pass/fail details."""
    token_ok = has_exact_token(output, spec.expected_token)
    passed = (rc == 0) and token_ok
    if passed:
        detail = spec.pass_detail or f"verified ({spec.expected_token})"
        return CheckResult(name=spec.name, passed=True, detail=detail)

    parts = [f"rc={rc}", f"token_present={token_ok}"]
    if context_info:
        parts.append(context_info)
    snippet = tail_snippet(output)
    parts.append(f"tail={snippet!r}")
    return CheckResult(name=spec.name, passed=False, detail=", ".join(parts))


def evaluate_mahi_lang_check(
    rc_set: int,
    out_set: str,
    rc_cur: int,
    out_cur: str,
    expected_token: str = "MAHI_LANG_OK_42",
) -> CheckResult:
    """Evaluate mahi-lang --set ur + state/RTL verification with full diagnostics."""
    token_ok = has_exact_token(out_cur, expected_token)
    passed = (rc_set == 0) and (rc_cur == 0) and token_ok
    if passed:
        return CheckResult(
            name="mahi_lang_ur",
            passed=True,
            detail="mahi-lang --set ur persisted ur + GTK_TEXT_DIRECTION=\"rtl\" (MAHI_LANG_OK_42)",
        )

    lang_env_match = re.search(
        r"---LANG_ENV_BEGIN---\n(.*?)\n---LANG_ENV_END---",
        out_cur,
        re.DOTALL,
    )
    if lang_env_match:
        lang_env_repr = "; ".join(
            line.strip() for line in lang_env_match.group(1).splitlines() if line.strip()
        )
    elif "---LANG_ENV_MISSING---" in out_cur:
        lang_env_repr = "<missing>"
    else:
        lang_env_repr = "<unreadable>"

    detail = (
        f"rc_set={rc_set}, rc_cur={rc_cur}, token_present={token_ok}, "
        f"lang_env={lang_env_repr!r}, "
        f"set_tail={tail_snippet(out_set, max_lines=4, max_chars=160)!r}, "
        f"cur_tail={tail_snippet(out_cur, max_lines=6, max_chars=240)!r}"
    )
    return CheckResult(name="mahi_lang_ur", passed=False, detail=detail)


# Declarative specifications for all guest shell checks (Zsh-safe POSIX syntax;
# avoids reserved Zsh variables such as $status or $path).
AUTH_CHECK_SPEC = TokenCheckSpec(
    name="mahi_auth",
    tag="WHOAMI",
    cmd=(
        'm_id="$(id -un 2>&1 || true)"; '
        'printf \'user=%s home=%s\\n\' "$m_id" "$HOME"; '
        'test "$m_id" = "mahi" && printf \'MAHI_AUTH_OK_%d\\n\' "$((6*7))"'
    ),
    expected_token="MAHI_AUTH_OK_42",
    step_timeout=25.0,
    pass_detail="Logged in as user 'mahi' (MAHI_AUTH_OK_42)",
)

POST_LOGIN_TOKEN_CHECKS: tuple[TokenCheckSpec, ...] = (
    TokenCheckSpec(
        name="live_sudo_nopasswd",
        tag="SUDO",
        cmd='sudo -n true && printf \'MAHI_SUDO_OK_%d\\n\' "$((7*8))"',
        expected_token="MAHI_SUDO_OK_56",
        step_timeout=20.0,
        pass_detail="sudo -n true succeeded passwordless in live session (MAHI_SUDO_OK_56)",
    ),
    TokenCheckSpec(
        name="ufw_default_deny",
        tag="UFW",
        cmd=(
            'm_out="$(sudo -n ufw status verbose 2>&1)"; '
            'printf \'%s\\n\' "$m_out"; '
            'printf \'%s\\n\' "$m_out" | grep -qiE \'^Status:[[:space:]]+active\' '
            '&& printf \'%s\\n\' "$m_out" | grep -qiE \'Default:[[:space:]]+deny[[:space:]]+\\(incoming\\)\' '
            '&& printf \'MAHI_UFW_OK_%d\\n\' "$((9*9))"'
        ),
        expected_token="MAHI_UFW_OK_81",
        step_timeout=20.0,
        pass_detail="UFW active with Default: deny (incoming) (MAHI_UFW_OK_81)",
    ),
    TokenCheckSpec(
        name="ssh_disabled",
        tag="SSH",
        cmd=(
            'm_en="$(systemctl is-enabled ssh.service 2>&1 || true)"; '
            'm_act="$(systemctl is-active ssh.service 2>&1 || true)"; '
            'printf \'enabled=%s active=%s\\n\' "$m_en" "$m_act"; '
            'test "$m_en" = "disabled" && test "$m_act" = "inactive" '
            '&& printf \'MAHI_SSH_OK_%d\\n\' "$((11*7))"'
        ),
        expected_token="MAHI_SSH_OK_77",
        step_timeout=20.0,
        pass_detail="ssh.service disabled and inactive (MAHI_SSH_OK_77)",
    ),
    TokenCheckSpec(
        name="root_locked",
        tag="ROOT_LOCK",
        cmd=(
            'm_out="$(sudo -n passwd -S root 2>&1)"; '
            'printf \'%s\\n\' "$m_out"; '
            'printf \'%s\\n\' "$m_out" | grep -qE \'^root[[:space:]]+L([[:space:]]|$)\' '
            '&& printf \'MAHI_ROOT_OK_%d\\n\' "$((12*4))"'
        ),
        expected_token="MAHI_ROOT_OK_48",
        step_timeout=20.0,
        pass_detail="root account locked (passwd -S root -> L, MAHI_ROOT_OK_48)",
    ),
    TokenCheckSpec(
        name="sshd_hardening_dropin",
        tag="SSHD_CFG",
        cmd=(
            'm_f=/etc/ssh/sshd_config.d/50-mahi-hardening.conf; '
            'test -f "$m_f" && cat "$m_f" || printf \'MISSING=%s\\n\' "$m_f"; '
            'test -f "$m_f" '
            '&& test ! -e /etc/ssh/sshd_config.d/10-mahi-allow-password.conf '
            '&& grep -qx \'PermitRootLogin no\' "$m_f" '
            '&& grep -qx \'PasswordAuthentication no\' "$m_f" '
            '&& grep -qx \'KbdInteractiveAuthentication no\' "$m_f" '
            '&& printf \'MAHI_SSHD_CFG_OK_%d\\n\' "$((13*3))"'
        ),
        expected_token="MAHI_SSHD_CFG_OK_39",
        step_timeout=20.0,
        pass_detail="50-mahi-hardening.conf enforces root/password/kbd-interactive off (MAHI_SSHD_CFG_OK_39)",
    ),
    TokenCheckSpec(
        name="calamares_removeuser_cfg",
        tag="CALAMARES",
        cmd=(
            'for m_p in /usr/share/applications/install-debian.desktop '
            '/etc/calamares/modules/removeuser.conf /etc/calamares/settings.conf; do '
            'test -f "$m_p" && printf \'FOUND=%s\\n\' "$m_p" || printf \'MISSING=%s\\n\' "$m_p"; done; '
            'grep -qx \'Exec=install-debian\' /usr/share/applications/install-debian.desktop '
            '&& grep -qx \'username: mahi\' /etc/calamares/modules/removeuser.conf '
            '&& grep -qE \'^[[:space:]]*-[[:space:]]+removeuser[[:space:]]*$\' /etc/calamares/settings.conf '
            '&& printf \'MAHI_CALAMARES_OK_%d\\n\' "$((8*8))"'
        ),
        expected_token="MAHI_CALAMARES_OK_64",
        step_timeout=20.0,
        pass_detail="Calamares launcher + removeuser.conf (username: mahi) + settings.conf verified (MAHI_CALAMARES_OK_64)",
    ),
    TokenCheckSpec(
        name="plymouth_mahi_theme",
        tag="PLYMOUTH",
        cmd=(
            'm_th="$(sudo -n plymouth-set-default-theme 2>&1 || true)"; '
            'printf \'theme=%s\\n\' "$m_th"; '
            'test "$m_th" = "mahi-boot" '
            '&& test -f /usr/share/plymouth/themes/mahi-boot/mahi-boot.plymouth '
            '&& test -f /usr/share/plymouth/themes/mahi-boot/frames/frame_0001.png '
            '&& printf \'MAHI_PLYMOUTH_OK_%d\\n\' "$((5*11))"'
        ),
        expected_token="MAHI_PLYMOUTH_OK_55",
        step_timeout=20.0,
        pass_detail="Plymouth default theme mahi-boot + descriptor + frames present (MAHI_PLYMOUTH_OK_55)",
    ),
    TokenCheckSpec(
        name="lightdm_live_autologin",
        tag="LIGHTDM",
        cmd=(
            'grep -E \'autologin-user|user-session\' /etc/lightdm/lightdm.conf '
            '/etc/lightdm/lightdm.conf.d/50-mahi.conf 2>&1 || true; '
            'grep -qx \'user-session=xfce\' /etc/lightdm/lightdm.conf.d/50-mahi.conf '
            '&& grep -qx \'autologin-user=mahi\' /etc/lightdm/lightdm.conf '
            '&& printf \'MAHI_LIGHTDM_OK_%d\\n\' "$((9*7))"'
        ),
        expected_token="MAHI_LIGHTDM_OK_63",
        step_timeout=20.0,
        pass_detail="LightDM user-session=xfce and live autologin-user=mahi active (MAHI_LIGHTDM_OK_63)",
    ),
    TokenCheckSpec(
        name="calamares_groups_and_trust",
        tag="CAL_POST",
        cmd=(
            'grep -nE \'wireshark|docker\' /etc/calamares/modules/users.conf 2>&1 || true; '
            'ls -la /etc/xdg/autostart/mahi-trust-calamares-icon.desktop '
            '/usr/local/bin/mahi-trust-calamares-icon 2>&1 || true; '
            'test -f /etc/calamares/modules/users.conf '
            '&& grep -qE \'^[[:space:]]*-[[:space:]]+wireshark[[:space:]]*$\' /etc/calamares/modules/users.conf '
            '&& grep -qE \'^[[:space:]]*-[[:space:]]+docker[[:space:]]*$\' /etc/calamares/modules/users.conf '
            '&& test -f /etc/xdg/autostart/mahi-trust-calamares-icon.desktop '
            '&& test -x /usr/local/bin/mahi-trust-calamares-icon '
            '&& printf \'MAHI_CALAMARES_POST_OK_%d\\n\' "$((14*3))"'
        ),
        expected_token="MAHI_CALAMARES_POST_OK_42",
        step_timeout=20.0,
        pass_detail="Calamares users.conf includes wireshark+docker and XFCE desktop-icon trust autostart is installed (MAHI_CALAMARES_POST_OK_42)",
    ),
)

MAHI_LANG_SET_CMD = "mahi-lang --set ur"
MAHI_LANG_VERIFY_CMD = (
    'm_cur="$(mahi-lang --current 2>&1 || true)"; '
    'printf \'cur=%s user=%s home=%s\\n\' "$m_cur" "$(id -un 2>&1 || true)" "$HOME"; '
    'if [ -f "$HOME/.config/mahi/lang.env" ]; then '
    'printf \'%s\\n\' \'---LANG_ENV_BEGIN---\'; '
    'cat "$HOME/.config/mahi/lang.env"; '
    'printf \'%s\\n\' \'---LANG_ENV_END---\'; '
    'else printf \'%s\\n\' \'---LANG_ENV_MISSING---\'; fi; '
    'test "$m_cur" = "ur" '
    '&& grep -qx \'export GTK_TEXT_DIRECTION="rtl"\' "$HOME/.config/mahi/lang.env" '
    '&& printf \'MAHI_LANG_OK_%d\\n\' "$((6*7))"'
)
MAHI_LANG_EXPECTED_TOKEN = "MAHI_LANG_OK_42"

EXPECTED_TOTAL_CHECKS = 2 + len(POST_LOGIN_TOKEN_CHECKS) + 1  # login + auth + token checks + mahi_lang_ur


def run_post_login_checks(
    runner: Callable[[str, str, float], tuple[int, str]],
    step_scale: float = 1.0,
    context_info: str = "",
) -> list[CheckResult]:
    """Execute ALL post-login checks without short-circuiting on failure."""
    results: list[CheckResult] = []

    for spec in POST_LOGIN_TOKEN_CHECKS:
        try:
            rc, out = runner(spec.tag, spec.cmd, spec.step_timeout * step_scale)
            results.append(evaluate_token_check(spec, rc, out, context_info=context_info))
        except Exception as exc:
            results.append(CheckResult(name=spec.name, passed=False, detail=f"exception: {exc}"))

    # mahi_lang_ur check (runs --set ur then verifies --current + ~/.config/mahi/lang.env)
    try:
        rc_set, out_set = runner("LANG_SET", MAHI_LANG_SET_CMD, 25.0 * step_scale)
        rc_cur, out_cur = runner("LANG_CUR", MAHI_LANG_VERIFY_CMD, 20.0 * step_scale)
        results.append(
            evaluate_mahi_lang_check(
                rc_set=rc_set,
                out_set=out_set,
                rc_cur=rc_cur,
                out_cur=out_cur,
                expected_token=MAHI_LANG_EXPECTED_TOKEN,
            )
        )
    except Exception as exc:
        results.append(CheckResult(name="mahi_lang_ur", passed=False, detail=f"exception: {exc}"))

    return results


def build_summary_payload(
    iso_path: str,
    firmware: str,
    accelerator: str,
    results: list[CheckResult],
    expected_min_checks: int = EXPECTED_TOTAL_CHECKS,
) -> dict:
    """Build a machine-readable JSON summary payload."""
    passed_count = sum(1 for r in results if r.passed)
    failed_count = sum(1 for r in results if not r.passed)
    overall_passed = (len(results) >= expected_min_checks) and (failed_count == 0)
    return {
        "iso": iso_path,
        "firmware": firmware,
        "accelerator": accelerator,
        "overall_passed": overall_passed,
        "passed_count": passed_count,
        "failed_count": failed_count,
        "total_count": len(results),
        "expected_min_checks": expected_min_checks,
        "checks": [asdict(r) for r in results],
    }


def write_summary_json(path: str | Path, payload: dict) -> None:
    target = Path(path)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(payload, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
