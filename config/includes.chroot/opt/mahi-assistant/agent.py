"""
Core Perception-Reasoning-Action Autonomous Agent & Shell Engine for ماہی Assistant.
Works in both Graphical Desktop (X11 + Shell) and Pure CLI / Headless (Shell-only) modes.
"""
from __future__ import annotations

import json
import re
import shlex
import subprocess
import threading
from typing import Any, Callable

from config import load_config
from human_control import (
    HumanController,
    KillSwitchTriggered,
    clear_kill_switch,
    is_gui_available,
)
from providers import call_provider, encode_image_file

# Patterns for everything except `rm` (which gets its own token-aware check
# below, because its recursive/force flags can be combined ("-rf"), separate
# ("-r -f"), long-form ("--recursive --force") or mixed, and a plain regex
# only ever catches the combined form).
DESTRUCTIVE_PATTERNS = [
    r"\bmkfs(\.\w+)?\b",
    r"\bdd\s+.*\bof=/dev/",
    r"\b(shutdown|reboot|poweroff|halt|init\s+0|init\s+6)\b",
    r":\(\)\s*\{\s*:\|:\s*&\s*\};:",
    r"\bchmod\s+-R\s+777\s+/",
    r"\bwipefs\b",
    r"\bshred\b.*(/dev/|/etc/|/home/)",
    r">\s*/dev/(sd|nvme|vd|xvd|mmcblk)[a-z0-9]",
    r"\btee\b.*/dev/(sd|nvme|vd|xvd|mmcblk)[a-z0-9]",
    r"\b(parted|sgdisk|fdisk|sfdisk|gdisk)\b.*\s/dev/",
    r"\bmkswap\s+/dev/",
    r"\bcryptsetup\s+(luksFormat|open\s+--type)\b",
    r"\bfind\s+/\S*\s+.*-delete\b",
    r"\bfind\s+/\S*\s+.*-exec\s+rm\b",
    r"\bmv\s+(/etc|/boot|/bin|/sbin|/usr|/var|/lib\w*|/home)/?(\s|$)",
    # Piping a network fetch straight into a shell: whatever that script does
    # happens with zero review.
    r"\b(curl|wget)\b[^\n|]*\|\s*(sudo\s+)?(bash|sh|zsh|python3?)\b",
]

_RM_RECURSIVE_FLAGS = {"-r", "-R", "--recursive"}
_RM_FORCE_FLAGS = {"-f", "--force"}
# Directories whose loss breaks the system even without an explicit -f.
_RM_DANGEROUS_TARGETS = {
    "/", "/etc", "/home", "/boot", "/bin", "/sbin", "/usr", "/var",
    "/lib", "/lib64", "/root", "/dev", "/proc", "/sys",
}


def _rm_is_destructive(tokens: list[str]) -> bool:
    """True for an `rm` invocation (tokens[0] == "rm") that combines recursive
    + force in any flag form/order, or that targets a directory whose loss
    would break the system even without -f."""
    has_recursive = False
    has_force = False
    targets: list[str] = []
    for tok in tokens[1:]:
        if tok == "--":
            continue
        if tok.startswith("--"):
            if tok in _RM_RECURSIVE_FLAGS:
                has_recursive = True
            if tok in _RM_FORCE_FLAGS:
                has_force = True
        elif tok.startswith("-") and len(tok) > 1:
            # combined short flags, e.g. -rf, -fr, -Rf
            if "r" in tok or "R" in tok:
                has_recursive = True
            if "f" in tok:
                has_force = True
        else:
            targets.append(tok.rstrip("/") or "/")
    if has_recursive and has_force:
        return True
    if has_recursive and any(t in _RM_DANGEROUS_TARGETS for t in targets):
        return True
    return False


def is_destructive_command(cmd: str) -> bool:
    """Detect high-risk shell commands that should require explicit user
    confirmation.

    This only decides whether to ask before running something; it is not an
    on/off switch, and nothing in this codebase — no config key, no prompt
    content, no "custom instructions" — can make it stand down. The one
    explicit opt-out is ``cfg["confirm_destructive"] = False``, set by
    whoever controls config.py on disk, same as before.

    Known gap, kept out on purpose rather than silently folded in here:
    actions that are dangerous for a different reason than data loss, such as
    `systemctl enable --now ssh`, are a "security-sensitive action" category
    of their own and are not covered by this destructive-command check.
    """
    lowered = cmd.strip()
    try:
        for piece in re.split(r"(?:&&|\|\||;|\|)", lowered):
            tokens = shlex.split(piece, posix=True)
            if not tokens:
                continue
            head = tokens
            # sudo/env/doas rm ...: re-check with the leading wrapper stripped
            if head[0] in ("sudo", "env", "doas") and len(head) > 1:
                rest = head[1:]
                while rest and ("=" in rest[0] or rest[0].startswith("-")):
                    rest = rest[1:]
                if rest:
                    head = rest
            if head and head[0].split("/")[-1] == "rm" and _rm_is_destructive(head):
                return True
    except ValueError:
        pass  # unbalanced quotes etc. — fall through to the patterns below
    return any(re.search(pat, lowered, flags=re.IGNORECASE) for pat in DESTRUCTIVE_PATTERNS)


def build_system_prompt(language: str = "auto", autonomous_mode: str = "chat", gui_enabled: bool = False) -> str:
    lang_directive = {
        "en": "Respond clearly in English.",
        "ur": "ہمیشہ شستہ، واضح اور درست اردو (Urdu script) میں جواب دیں۔",
        "roman-ur": "Hamesha saaf, qudrati Roman Urdu mein jawab dein (Urdu ko English script mein likhein).",
        "auto": (
            "Automatically match the user's language seamlessly: if they write English, reply in English; "
            "if they write اردو (Urdu script), reply in natural Urdu script; "
            "if they write Roman Urdu, reply in natural Roman Urdu."
        ),
    }.get(language, "Match the user's language (English, اردو, or Roman Urdu).")

    if autonomous_mode == "chat":
        return (
            "You are ماہی Assistant, the built-in high-performance Linux security & engineering AI inside ماہی.\n"
            f"{lang_directive}\n"
            "Provide concise, accurate, actionable technical guidance."
        )

    gui_actions = (
        '  {"action":"click","x":500,"y":300,"reason":"..."},\n'
        '  {"action":"double_click","x":500,"y":300,"reason":"..."},\n'
        '  {"action":"right_click","x":500,"y":300,"reason":"..."},\n'
        '  {"action":"move","x":500,"y":300,"reason":"..."},\n'
        '  {"action":"type","text":"hello یا سلام","reason":"..."},\n'
        '  {"action":"hotkey","keys":"ctrl+l","reason":"..."},\n'
        '  {"action":"scroll","clicks":-3,"reason":"..."},\n'
        '  {"action":"screenshot","reason":"..."},\n'
        '  {"action":"ocr","reason":"..."},\n'
        if gui_enabled and autonomous_mode == "gui"
        else ""
    )

    return (
        "You are ماہی Autonomous Agent running natively inside ماہی Linux.\n"
        f"{lang_directive}\n"
        "You operate in a Perception-Reasoning-Action loop. Output EXACTLY ONE JSON object per step (no markdown fences):\n"
        "Allowed actions:\n"
        '  {"action":"shell","command":"<bash command>","reason":"..."}\n'
        f"{gui_actions}"
        '  {"action":"done","summary":"<final answer in user language>"}\n'
        "Use shell commands for terminal, networking, pentesting, and file tasks. "
        "Finish with action='done' as soon as the goal is complete."
    )


def parse_action_json(text: str) -> dict[str, Any] | None:
    """Extract a single action JSON object from LLM text (handles fenced or inline JSON)."""
    cleaned = text.strip()
    fence = re.search(r"```(?:json)?\s*(\{.*?\})\s*```", cleaned, flags=re.DOTALL)
    if fence:
        cleaned = fence.group(1)
    else:
        brace_start = cleaned.find("{")
        brace_end = cleaned.rfind("}")
        if brace_start != -1 and brace_end > brace_start:
            cleaned = cleaned[brace_start : brace_end + 1]
    try:
        parsed = json.loads(cleaned)
        if isinstance(parsed, dict) and "action" in parsed:
            return parsed
    except Exception:
        pass
    return None


class MahiAgent:
    """Autonomous multi-provider agent supporting Chat, Autonomous Shell, and Autonomous GUI modes."""

    def __init__(
        self,
        cfg: dict[str, Any] | None = None,
        confirm_callback: Callable[[str], bool] | None = None,
        log_callback: Callable[[str], None] | None = None,
    ) -> None:
        self.cfg = cfg or load_config()
        self.history: list[dict[str, str]] = []
        self.stop_event = threading.Event()
        self.controller = HumanController(stop_event=self.stop_event)
        self.confirm_callback = confirm_callback
        self.log_callback = log_callback or (lambda _msg: None)

    def stop(self) -> None:
        self.stop_event.set()

    def reset_history(self) -> None:
        self.history.clear()

    def _run_shell(self, command: str) -> str:
        if self.cfg.get("confirm_destructive", True) and is_destructive_command(command):
            if self.confirm_callback is None:
                return "[BLOCKED] Destructive command rejected because no interactive confirmation handler is active."
            if not self.confirm_callback(command):
                return "[ABORTED] User declined destructive command."

        self.log_callback(f"[SHELL] $ {command}")
        try:
            proc = subprocess.run(
                ["bash", "-lc", command],
                capture_output=True,
                text=True,
                timeout=60,
            )
            combined = (proc.stdout + ("\n" + proc.stderr if proc.stderr else "")).strip()
            if len(combined) > 6000:
                combined = combined[:6000] + "\n...[output truncated]..."
            return f"exit_code={proc.returncode}\n{combined}"
        except subprocess.TimeoutExpired:
            return "exit_code=124\n[ERROR] Command timed out after 60s."
        except Exception as exc:
            return f"exit_code=1\n[ERROR] {exc}"

    def chat(
        self,
        user_prompt: str,
        provider_override: str | None = None,
        model_override: str | None = None,
        language_override: str | None = None,
    ) -> str:
        lang = language_override or self.cfg.get("language", "auto")
        sys_prompt = build_system_prompt(language=lang, autonomous_mode="chat", gui_enabled=False)
        self.history.append({"role": "user", "content": user_prompt})
        resp = call_provider(
            self.cfg,
            self.history,
            sys_prompt,
            provider_override=provider_override,
            model_override=model_override,
        )
        self.history.append({"role": "assistant", "content": resp.text})
        return resp.text

    def run_autonomous(
        self,
        goal: str,
        mode: str = "shell",  # 'shell' | 'gui'
        provider_override: str | None = None,
        model_override: str | None = None,
        language_override: str | None = None,
    ) -> str:
        clear_kill_switch()
        self.stop_event.clear()

        gui_active = mode == "gui" and is_gui_available()
        if mode == "gui" and not gui_active:
            self.log_callback("[INFO] Pure CLI / Headless mode detected — GUI automation disabled, running Autonomous Shell.")
            mode = "shell"

        lang = language_override or self.cfg.get("language", "auto")
        sys_prompt = build_system_prompt(language=lang, autonomous_mode=mode, gui_enabled=gui_active)
        max_steps = int(self.cfg.get("max_steps", 12))
        screen_size = self.controller.get_screen_size() if gui_active else (1280, 720)

        loop_msgs: list[dict[str, str]] = [
            {"role": "user", "content": f"Goal: {goal}\nEnvironment: {'X11 GUI ' + str(screen_size) if gui_active else 'Pure CLI / Linux Shell'}"}
        ]

        for step in range(1, max_steps + 1):
            try:
                self.controller.check_kill_switch()
            except KillSwitchTriggered as exc:
                self.log_callback(f"[KILL-SWITCH] {exc}")
                return str(exc)

            screenshot_b64: str | None = None
            if gui_active:
                try:
                    shot_path = self.controller.capture_screenshot()
                    screenshot_b64 = encode_image_file(shot_path)
                    win_list = ", ".join(f"{w.title} ({w.geometry})" for w in self.controller.get_active_windows()[:8])
                    if win_list and step == 1:
                        loop_msgs[-1]["content"] += f"\nOpen windows: {win_list}"
                except Exception as exc:
                    self.log_callback(f"[WARN] Screen capture skipped: {exc}")

            self.log_callback(f"[STEP {step}/{max_steps}] Reasoning...")
            resp = call_provider(
                self.cfg,
                loop_msgs,
                sys_prompt,
                provider_override=provider_override,
                model_override=model_override,
                screenshot_b64=screenshot_b64,
                enable_computer_use=False,
                screen_size=screen_size,
            )
            loop_msgs.append({"role": "assistant", "content": resp.text})
            action_obj = parse_action_json(resp.text)

            if not action_obj:
                return resp.text

            act = str(action_obj.get("action", "")).lower()
            reason = str(action_obj.get("reason", ""))
            if reason:
                self.log_callback(f"  Reason: {reason}")

            if act == "done":
                return str(action_obj.get("summary", resp.text))

            try:
                self.controller.check_kill_switch()
                if act == "shell":
                    obs = self._run_shell(str(action_obj.get("command", "")))
                elif gui_active and act == "click":
                    self.controller.click(int(action_obj["x"]), int(action_obj["y"]), button=1, clicks=1)
                    obs = f"Clicked ({action_obj['x']}, {action_obj['y']})"
                elif gui_active and act == "double_click":
                    self.controller.click(int(action_obj["x"]), int(action_obj["y"]), button=1, clicks=2)
                    obs = f"Double-clicked ({action_obj['x']}, {action_obj['y']})"
                elif gui_active and act == "right_click":
                    self.controller.click(int(action_obj["x"]), int(action_obj["y"]), button=3, clicks=1)
                    obs = f"Right-clicked ({action_obj['x']}, {action_obj['y']})"
                elif gui_active and act == "move":
                    self.controller.move_mouse(int(action_obj["x"]), int(action_obj["y"]))
                    obs = f"Moved cursor to ({action_obj['x']}, {action_obj['y']})"
                elif gui_active and act == "type":
                    self.controller.type_text(str(action_obj.get("text", "")))
                    obs = "Typed text successfully."
                elif gui_active and act == "hotkey":
                    self.controller.hotkey(str(action_obj.get("keys", "")))
                    obs = f"Pressed hotkey {action_obj.get('keys')}"
                elif gui_active and act == "scroll":
                    self.controller.scroll(int(action_obj.get("clicks", -3)))
                    obs = f"Scrolled {action_obj.get('clicks')}"
                elif gui_active and act == "ocr":
                    obs = f"OCR Text:\n{self.controller.ocr_screen()}"
                elif gui_active and act == "screenshot":
                    obs = "Captured fresh screenshot for next step."
                else:
                    obs = f"Unsupported or unavailable action '{act}' in mode '{mode}'."
            except KillSwitchTriggered as exc:
                self.log_callback(f"[KILL-SWITCH] {exc}")
                return str(exc)
            except Exception as exc:
                obs = f"[ERROR] Action '{act}' failed: {exc}"

            self.log_callback(f"  Observation: {obs[:240]}")
            loop_msgs.append({"role": "user", "content": f"Action observation:\n{obs}"})

        return "Reached maximum autonomous steps without explicit 'done' action."
