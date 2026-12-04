#!/usr/bin/env python3
"""
ماہی Autonomous Tri-Lingual AI Agent — Full CLI & Stdin Pipe Interface (/usr/local/bin/mahi-agent)
Works identically in Pure CLI TTYs, SSH sessions, and GUI QTerminal.

Examples:
  mahi-agent                                           # Interactive tri-lingual REPL
  nmap -sV 10.10.10.1 | mahi-agent --provider deepseek "roman urdu mein explain karo"
  mahi-agent --auto "check open listening ports and summarize risks"
  mahi-agent --provider phantom --model qwen2.5-coder "write a fast python port scanner"
"""
from __future__ import annotations

import argparse
import secrets
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from agent import MahiAgent, wrap_untrusted_data
from config import (
    PROVIDER_ALIASES,
    PROVIDER_MODELS,
    VALID_AUTO_POLICIES,
    load_config,
    normalize_provider,
    resolve_model,
    save_config,
)
from human_control import is_gui_available
from i18n import load_ui_catalog
from providers import list_ollama_models

CYAN = "\033[1;36m"
GREEN = "\033[1;32m"
YELLOW = "\033[1;33m"
RED = "\033[1;31m"
DIM = "\033[2m"
RESET = "\033[0m"


def make_cli_confirm(lang_setting: str = "auto"):
    cat = load_ui_catalog(lang_setting)
    prompt_msg = cat.get("cli", {}).get("confirm_destructive", "Execute anyway? [y/N]: ")

    def _cli_confirm(command: str) -> bool:
        print(f"\n{YELLOW}[SAFETY GATE]{RESET} Approval required:\n  {RED}{command}{RESET}")
        try:
            ans = input(prompt_msg).strip().lower()
            return ans in ("y", "yes")
        except EOFError:
            return False

    return _cli_confirm


def print_repl_help() -> None:
    print(
        f"{CYAN}━━━ ماہی Agent Commands ━━━{RESET}\n"
        "  /provider <gemini|claude|deepseek|ollama|phantom>  Hot-switch AI provider\n"
        "  /model <model_name>                                Switch model for active provider\n"
        "  /lang <auto|en|ur|roman-ur>                        Set reply & UI language\n"
        "  /policy <read_only|confirm_all|unrestricted_non_destructive>  Set --auto boundary\n"
        "  /tools                                             List registered custom tools\n"
        "  /auto <goal>                                       Run autonomous Shell loop\n"
        "  /gui <goal>                                        Run autonomous X11 GUI + Shell loop\n"
        "  /key <gemini|claude|deepseek> <api_key>            Save API key to config.json\n"
        "  /phantom (or /ollama)                              List local Phantom/Ollama models\n"
        "  /clear                                             Clear conversation history\n"
        "  /exit                                              Quit REPL"
    )


def interactive_repl(agent: MahiAgent) -> int:
    cat = load_ui_catalog(agent.cfg.get("language", "auto"))
    cli_strings = cat.get("cli", {})
    gui_note = (
        "X11 GUI + Shell ready"
        if is_gui_available()
        else cli_strings.get("assistant_cli_only", "Pure CLI mode (Shell engine active; X11 GUI disabled)")
    )
    print(f"{CYAN}━━━ {cat.get('menu', {}).get('assistant_title', 'ماہی Autonomous Tri-Lingual AI Agent')} ━━━{RESET}")
    print(f"  Provider : {GREEN}{agent.cfg['provider']}{RESET} ({resolve_model(agent.cfg, agent.cfg['provider'])})")
    print(f"  Language : {agent.cfg.get('language', 'auto')}  |  Auto Policy: {agent.cfg.get('auto_policy', 'read_only')}")
    print(f"  Mode     : {gui_note}")
    print(f"  {cli_strings.get('assistant_welcome', 'Type a prompt in English, اردو, or Roman Urdu — or type /help.')}\n")

    while True:
        try:
            prompt = input(f"{CYAN}ماہی>{RESET} ").strip()
        except (KeyboardInterrupt, EOFError):
            print()
            return 0
        if not prompt:
            continue

        if prompt.startswith("/"):
            parts = prompt.split(maxsplit=2)
            cmd = parts[0].lower()
            if cmd in ("/exit", "/quit"):
                return 0
            if cmd == "/help":
                print_repl_help()
                continue
            if cmd == "/clear":
                agent.reset_history()
                print(f"{DIM}Conversation cleared.{RESET}")
                continue
            if cmd == "/tools":
                tools = agent.tool_registry.list_tools()
                if not tools:
                    print("No custom tools registered. Drop JSON manifests in ~/.config/mahi-assistant/tools/.")
                else:
                    for t in tools:
                        tag = "read-only" if t.read_only else "confirm-required"
                        print(f"  • {t.name} [{tag}] — {t.description}")
                continue
            if cmd == "/policy" and len(parts) >= 2:
                pol = parts[1].lower()
                if pol not in VALID_AUTO_POLICIES:
                    print(f"{RED}Choose: {' | '.join(VALID_AUTO_POLICIES)}{RESET}")
                else:
                    agent.cfg["auto_policy"] = pol
                    save_config(agent.cfg)
                    print(f"{GREEN}[OK]{RESET} Autonomous execution policy set to {pol}")
                continue
            if cmd == "/provider" and len(parts) >= 2:
                prov = normalize_provider(parts[1])
                if prov not in PROVIDER_MODELS:
                    print(f"{RED}Unknown provider. Choose: {', '.join(PROVIDER_MODELS)} (alias: phantom){RESET}")
                else:
                    agent.cfg["provider"] = prov
                    save_config(agent.cfg)
                    print(f"{GREEN}[OK]{RESET} Switched provider to {prov} ({resolve_model(agent.cfg, prov)})")
                continue
            if cmd == "/model" and len(parts) >= 2:
                prov = agent.cfg["provider"]
                agent.cfg["models"][prov] = parts[1]
                save_config(agent.cfg)
                print(f"{GREEN}[OK]{RESET} Set {prov} model to {parts[1]}")
                continue
            if cmd == "/lang" and len(parts) >= 2:
                lang = parts[1].lower()
                if lang not in ("auto", "en", "ur", "roman-ur"):
                    print(f"{RED}Choose: auto | en | ur | roman-ur{RESET}")
                else:
                    agent.cfg["language"] = lang
                    save_config(agent.cfg)
                    agent.confirm_callback = make_cli_confirm(lang)
                    print(f"{GREEN}[OK]{RESET} Language set to {lang}")
                continue
            if cmd == "/key" and len(parts) == 3:
                prov = normalize_provider(parts[1])
                if prov in ("gemini", "claude", "deepseek"):
                    agent.cfg["api_keys"][prov] = parts[2]
                    save_config(agent.cfg)
                    print(f"{GREEN}[OK]{RESET} Saved API key for {prov} in ~/.config/mahi-assistant/config.json")
                else:
                    print(f"{RED}Specify gemini, claude, or deepseek.{RESET}")
                continue
            if cmd in ("/ollama", "/phantom"):
                models = list_ollama_models(agent.cfg.get("ollama_url", "http://127.0.0.1:11434"))
                print("Local Phantom / Ollama models:", ", ".join(models) if models else "(none running / none pulled yet)")
                continue
            if cmd == "/auto" and len(parts) >= 2:
                goal = prompt[len("/auto") :].strip()
                try:
                    result = agent.run_autonomous(goal, mode="shell")
                    print(f"\n{GREEN}{result}{RESET}\n")
                except Exception as exc:
                    print(f"{RED}[ERROR]{RESET} {exc}")
                continue
            if cmd == "/gui" and len(parts) >= 2:
                goal = prompt[len("/gui") :].strip()
                try:
                    result = agent.run_autonomous(goal, mode="gui")
                    print(f"\n{GREEN}{result}{RESET}\n")
                except Exception as exc:
                    print(f"{RED}[ERROR]{RESET} {exc}")
                continue
            print(f"{YELLOW}Unknown command. Type /help.{RESET}")
            continue

        try:
            reply = agent.chat(prompt)
            print(f"\n{reply}\n")
        except Exception as exc:
            print(f"{RED}[ERROR]{RESET} {exc}")


def build_parser() -> argparse.ArgumentParser:
    provider_choices = list(PROVIDER_MODELS.keys()) + list(PROVIDER_ALIASES.keys())
    parser = argparse.ArgumentParser(
        prog="mahi-agent",
        description="ماہی Autonomous Tri-Lingual AI Agent (CLI, Stdin Pipe & Interactive REPL)",
    )
    parser.add_argument("prompt", nargs="*", help="Prompt or task (reads piped stdin automatically)")
    parser.add_argument("--provider", choices=provider_choices, help="Override active LLM provider (phantom = local ollama-compatible)")
    parser.add_argument("--model", help="Override model name")
    parser.add_argument("--lang", choices=["auto", "en", "ur", "roman-ur"], help="Response & UI language")
    parser.add_argument("--auto", action="store_true", help="Run autonomous Shell loop (default policy: read_only)")
    parser.add_argument("--gui-auto", action="store_true", help="Run autonomous X11 GUI + Shell loop (auto-disables in Pure CLI)")
    parser.add_argument(
        "--auto-policy",
        choices=list(VALID_AUTO_POLICIES),
        help="Autonomous command trust boundary (default: read_only). Destructive commands are always gated.",
    )
    return parser


def main() -> int:
    parser = build_parser()
    args = parser.parse_args()
    cfg = load_config()
    if args.auto_policy:
        cfg["auto_policy"] = args.auto_policy

    effective_lang = args.lang or cfg.get("language", "auto")
    # Only attach interactive confirm callback when stdin is a real TTY; piped
    # invocations fail-closed for destructive or out-of-policy commands.
    confirm_fn = make_cli_confirm(effective_lang) if sys.stdin.isatty() else None
    agent = MahiAgent(
        cfg=cfg,
        confirm_callback=confirm_fn,
        log_callback=lambda m: print(f"{DIM}{m}{RESET}", file=sys.stderr),
    )

    stdin_data = ""
    if not sys.stdin.isatty():
        stdin_data = sys.stdin.read().strip()

    user_text = " ".join(args.prompt).strip()

    if not user_text and not stdin_data:
        return interactive_repl(agent)

    try:
        if args.auto or args.gui_auto:
            mode = "gui" if args.gui_auto else "shell"
            goal = user_text or "Inspect and summarize the piped input safely."
            out = agent.run_autonomous(
                goal,
                mode=mode,
                provider_override=args.provider,
                model_override=args.model,
                language_override=args.lang,
                auto_policy=cfg.get("auto_policy", "read_only"),
                untrusted_context=stdin_data or None,
            )
        else:
            full_prompt = user_text
            if stdin_data:
                fenced = wrap_untrusted_data("piped_stdin", stdin_data, secrets.token_hex(6))
                if user_text:
                    full_prompt = f"{user_text}\n\nPiped external data:\n{fenced}"
                else:
                    full_prompt = f"Analyze and explain the following external data:\n\n{fenced}"
            out = agent.chat(
                full_prompt,
                provider_override=args.provider,
                model_override=args.model,
                language_override=args.lang,
            )
        print(out)
        return 0
    except Exception as exc:
        print(f"{RED}[ERROR]{RESET} {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
