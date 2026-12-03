#!/usr/bin/env python3
"""
ماہی Autonomous Tri-Lingual AI Agent — Full CLI & Stdin Pipe Interface (/usr/local/bin/mahi-agent)
Works identically in Pure CLI TTYs, SSH sessions, and GUI QTerminal.

Examples:
  mahi-agent                                           # Interactive tri-lingual REPL
  nmap -sV 10.10.10.1 | mahi-agent --provider deepseek "roman urdu mein explain karo"
  mahi-agent --auto "check open listening ports and summarize risks"
  mahi-agent --provider ollama --model qwen2.5-coder "write a fast python port scanner"
"""
from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from agent import MahiAgent
from config import PROVIDER_MODELS, load_config, resolve_model, save_config
from human_control import is_gui_available
from providers import list_ollama_models

CYAN = "\033[1;36m"
GREEN = "\033[1;32m"
YELLOW = "\033[1;33m"
RED = "\033[1;31m"
DIM = "\033[2m"
RESET = "\033[0m"


def cli_confirm(command: str) -> bool:
    print(f"\n{YELLOW}[SAFETY GATE]{RESET} Destructive command requested:\n  {RED}{command}{RESET}")
    try:
        ans = input("Execute anyway? [y/N]: ").strip().lower()
        return ans in ("y", "yes")
    except EOFError:
        return False


def print_repl_help() -> None:
    print(
        f"{CYAN}━━━ ماہی Agent Commands ━━━{RESET}\n"
        "  /provider <gemini|claude|deepseek|ollama>   Hot-switch AI provider\n"
        "  /model <model_name>                         Switch model for active provider\n"
        "  /lang <auto|en|ur|roman-ur>                 Set reply language\n"
        "  /auto <goal>                                Run autonomous Shell loop\n"
        "  /gui <goal>                                 Run autonomous X11 GUI + Shell loop\n"
        "  /key <gemini|claude|deepseek> <api_key>     Save API key to config.json\n"
        "  /ollama                                     List local Ollama models\n"
        "  /clear                                      Clear conversation history\n"
        "  /exit                                       Quit REPL"
    )


def interactive_repl(agent: MahiAgent) -> int:
    gui_note = "X11 GUI + Shell ready" if is_gui_available() else "Pure CLI mode (Shell engine active; X11 GUI disabled)"
    print(f"{CYAN}━━━ ماہی Autonomous Tri-Lingual AI Agent ━━━{RESET}")
    print(f"  Provider : {GREEN}{agent.cfg['provider']}{RESET} ({resolve_model(agent.cfg, agent.cfg['provider'])})")
    print(f"  Language : {agent.cfg.get('language', 'auto')}  |  Mode: {gui_note}")
    print(f"  Type a prompt in English, اردو, or Roman Urdu — or type /help.\n")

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
            if cmd == "/provider" and len(parts) >= 2:
                prov = parts[1].lower()
                if prov not in PROVIDER_MODELS:
                    print(f"{RED}Unknown provider. Choose: {', '.join(PROVIDER_MODELS)}{RESET}")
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
                    print(f"{GREEN}[OK]{RESET} Language set to {lang}")
                continue
            if cmd == "/key" and len(parts) == 3:
                prov = parts[1].lower()
                if prov in ("gemini", "claude", "deepseek"):
                    agent.cfg["api_keys"][prov] = parts[2]
                    save_config(agent.cfg)
                    print(f"{GREEN}[OK]{RESET} Saved API key for {prov} in ~/.config/mahi-assistant/config.json")
                else:
                    print(f"{RED}Specify gemini, claude, or deepseek.{RESET}")
                continue
            if cmd == "/ollama":
                models = list_ollama_models(agent.cfg.get("ollama_url", "http://127.0.0.1:11434"))
                print("Local Ollama models:", ", ".join(models) if models else "(none running / none pulled yet)")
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
    parser = argparse.ArgumentParser(
        prog="mahi-agent",
        description="ماہی Autonomous Tri-Lingual AI Agent (CLI, Stdin Pipe & Interactive REPL)",
    )
    parser.add_argument("prompt", nargs="*", help="Prompt or task (reads piped stdin automatically)")
    parser.add_argument("--provider", choices=list(PROVIDER_MODELS.keys()), help="Override active LLM provider")
    parser.add_argument("--model", help="Override model name")
    parser.add_argument("--lang", choices=["auto", "en", "ur", "roman-ur"], help="Response language")
    parser.add_argument("--auto", action="store_true", help="Run autonomous Shell Perception-Reasoning-Action loop")
    parser.add_argument("--gui-auto", action="store_true", help="Run autonomous X11 GUI + Shell loop (auto-disables in Pure CLI)")
    parser.add_argument("--yes", action="store_true", help="Auto-confirm destructive shell commands (use with caution)")
    return parser


def main() -> int:
    parser = build_parser()
    args = parser.parse_args()
    cfg = load_config()
    if args.yes:
        cfg["confirm_destructive"] = False

    confirm_fn = (lambda _cmd: True) if args.yes else cli_confirm
    agent = MahiAgent(cfg=cfg, confirm_callback=confirm_fn, log_callback=lambda m: print(f"{DIM}{m}{RESET}", file=sys.stderr))

    stdin_data = ""
    if not sys.stdin.isatty():
        stdin_data = sys.stdin.read().strip()

    user_text = " ".join(args.prompt).strip()

    if not user_text and not stdin_data:
        return interactive_repl(agent)

    full_prompt = user_text
    if stdin_data:
        if user_text:
            full_prompt = f"{user_text}\n\n--- Piped Input ---\n{stdin_data}"
        else:
            full_prompt = f"Analyze and explain the following output:\n\n{stdin_data}"

    try:
        if args.auto or args.gui_auto:
            mode = "gui" if args.gui_auto else "shell"
            out = agent.run_autonomous(
                full_prompt,
                mode=mode,
                provider_override=args.provider,
                model_override=args.model,
                language_override=args.lang,
            )
        else:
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
