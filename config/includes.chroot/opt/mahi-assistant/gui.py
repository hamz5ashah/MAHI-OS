#!/usr/bin/env python3
"""
ماہی Assistant — Ethereal Abyssal Teal (#030e14) & Luminous Ice-Cyan (#5be2ff)
Native Desktop GUI Overlay (/usr/local/bin/mahi-assistant-gui, bound to Super+Space).
"""
from __future__ import annotations

import os
import sys
import threading
import tkinter as tk
from pathlib import Path
from tkinter import messagebox, scrolledtext, ttk

sys.path.insert(0, str(Path(__file__).resolve().parent))

from agent import MahiAgent
from config import PROVIDER_MODELS, load_config, resolve_model, save_config
from human_control import clear_kill_switch, trigger_kill_switch
from i18n import load_ui_catalog
from providers import list_ollama_models

BG_ABYSS = "#030e14"
BG_SURFACE = "#071c26"
BG_INPUT = "#0b2634"
ACCENT_CYAN = "#5be2ff"
TEXT_MAIN = "#dff9ff"
TEXT_MUTED = "#7ab8c9"
DANGER_RED = "#ff5c7a"


class MahiAssistantGUI:
    def __init__(self, root: tk.Tk) -> None:
        self.root = root
        self.cfg = load_config()
        self.catalog = load_ui_catalog(self.cfg.get("language", "auto"))
        self.agent = MahiAgent(
            cfg=self.cfg,
            confirm_callback=self._confirm_destructive_gui,
            log_callback=self._append_log_threadsafe,
        )
        self.worker: threading.Thread | None = None

        self.root.title(self.catalog.get("menu", {}).get("assistant_title", "ماہی Assistant"))
        self.root.geometry("840x620")
        self.root.configure(bg=BG_ABYSS)
        self.root.attributes("-topmost", False)

        # Emergency kill-switch binding inside GUI window as well as global Ctrl+Alt+K
        self.root.bind("<Control-Alt-k>", lambda _e: self._on_kill_switch())
        self.root.bind("<Control-Alt-K>", lambda _e: self._on_kill_switch())

        self._style_ttk()
        self._build_ui()
        self._apply_ui_strings()
        self._sync_models()
        welcome = self.catalog.get("cli", {}).get(
            "assistant_welcome",
            "Welcome! Ask in English, اردو, or Roman Urdu. Switch providers live above.",
        )
        self._append_chat(self.catalog.get("menu", {}).get("assistant_title", "ماہی Assistant"), welcome)

    def _style_ttk(self) -> None:
        style = ttk.Style(self.root)
        style.theme_use("clam")
        style.configure(
            "Mahi.TCombobox",
            fieldbackground=BG_INPUT,
            background=BG_SURFACE,
            foreground=TEXT_MAIN,
            arrowcolor=ACCENT_CYAN,
            bordercolor="#144357",
        )

    def _build_ui(self) -> None:
        # Top header bar
        header = tk.Frame(self.root, bg=BG_SURFACE, padx=14, pady=10)
        header.pack(fill="x")

        self.title_lbl = tk.Label(
            header,
            text="ماہی Assistant",
            bg=BG_SURFACE,
            fg=ACCENT_CYAN,
            font=("Noto Sans", 14, "bold"),
        )
        self.title_lbl.pack(side="left")

        self.kill_btn = tk.Button(
            header,
            text="KILL (Ctrl+Alt+K)",
            command=self._on_kill_switch,
            bg=DANGER_RED,
            fg="#ffffff",
            font=("Noto Sans", 9, "bold"),
            relief="flat",
            padx=10,
            pady=4,
            cursor="hand2",
        )
        self.kill_btn.pack(side="right", padx=(8, 0))

        self.keys_btn = tk.Button(
            header,
            text="API Keys",
            command=self._open_keys_dialog,
            bg="#0e3142",
            fg=ACCENT_CYAN,
            font=("Noto Sans", 9, "bold"),
            relief="flat",
            padx=10,
            pady=4,
            cursor="hand2",
        )
        self.keys_btn.pack(side="right")

        # Controls bar: Provider | Model | Language | Mode
        ctrl = tk.Frame(self.root, bg=BG_ABYSS, padx=14, pady=8)
        ctrl.pack(fill="x")

        self.provider_var = tk.StringVar(value=self.cfg.get("provider", "gemini"))
        self.model_var = tk.StringVar(value=resolve_model(self.cfg, self.provider_var.get()))
        self.lang_var = tk.StringVar(value=self.cfg.get("language", "auto"))
        self.mode_var = tk.StringVar(value="chat")

        def add_picker(label_text: str, var: tk.StringVar, values: list[str], width: int = 14) -> tuple[tk.Label, ttk.Combobox]:
            box = tk.Frame(ctrl, bg=BG_ABYSS)
            box.pack(side="left", padx=(0, 12))
            lbl = tk.Label(box, text=label_text, bg=BG_ABYSS, fg=TEXT_MUTED, font=("Noto Sans", 8))
            lbl.pack(anchor="w")
            cb = ttk.Combobox(box, textvariable=var, values=values, width=width, state="readonly", style="Mahi.TCombobox")
            cb.pack()
            return lbl, cb

        self.lbl_prov, cb_prov = add_picker("Provider", self.provider_var, list(PROVIDER_MODELS.keys()), width=11)
        self.lbl_model, self.cb_model = add_picker("Model", self.model_var, PROVIDER_MODELS[self.provider_var.get()], width=21)
        self.lbl_lang, cb_lang = add_picker("Language", self.lang_var, ["auto", "en", "ur", "roman-ur"], width=10)
        self.lbl_mode, _ = add_picker("Mode", self.mode_var, ["chat", "shell", "gui"], width=9)

        cb_prov.bind("<<ComboboxSelected>>", self._on_provider_changed)
        self.cb_model.bind("<<ComboboxSelected>>", self._on_model_changed)
        cb_lang.bind("<<ComboboxSelected>>", self._on_lang_changed)

        # Transcript area
        self.transcript = scrolledtext.ScrolledText(
            self.root,
            bg="#04131b",
            fg=TEXT_MAIN,
            insertbackground=ACCENT_CYAN,
            font=("Noto Sans", 11),
            wrap="word",
            relief="flat",
            padx=12,
            pady=10,
        )
        self.transcript.pack(fill="both", expand=True, padx=14, pady=(2, 8))
        self.transcript.tag_config("sender", foreground=ACCENT_CYAN, font=("Noto Sans", 10, "bold"))
        self.transcript.tag_config("log", foreground=TEXT_MUTED, font=("Fira Code", 9))
        self.transcript.tag_config("error", foreground=DANGER_RED)
        self.transcript.configure(state="disabled")

        # Input row
        footer = tk.Frame(self.root, bg=BG_ABYSS, padx=14, pady=10)
        footer.pack(fill="x")

        self.entry = tk.Entry(
            footer,
            bg=BG_INPUT,
            fg=TEXT_MAIN,
            insertbackground=ACCENT_CYAN,
            font=("Noto Sans", 11),
            relief="flat",
        )
        self.entry.pack(side="left", fill="x", expand=True, ipady=8, padx=(0, 10))
        self.entry.bind("<Return>", lambda _e: self._on_send())
        self.entry.focus_set()

        self.send_btn = tk.Button(
            footer,
            text="Send",
            command=self._on_send,
            bg=ACCENT_CYAN,
            fg=BG_ABYSS,
            activebackground="#8cecff",
            font=("Noto Sans", 10, "bold"),
            relief="flat",
            padx=20,
            pady=7,
            cursor="hand2",
        )
        self.send_btn.pack(side="right")

    def _apply_ui_strings(self) -> None:
        self.catalog = load_ui_catalog(self.lang_var.get())
        cli_s = self.catalog.get("cli", {})
        menu_s = self.catalog.get("menu", {})
        title = menu_s.get("assistant_title", "ماہی Assistant")
        self.root.title(title)
        self.title_lbl.configure(text=title)
        self.kill_btn.configure(text=cli_s.get("gui_stop", "KILL (Ctrl+Alt+K)"))
        self.keys_btn.configure(text=cli_s.get("gui_keys", "API Keys"))
        self.lbl_prov.configure(text=cli_s.get("gui_provider", "Provider"))
        self.lbl_model.configure(text=cli_s.get("gui_model", "Model"))
        self.lbl_lang.configure(text=cli_s.get("gui_language", "Language"))
        self.lbl_mode.configure(text=cli_s.get("gui_mode", "Mode"))
        self.send_btn.configure(text=cli_s.get("gui_send", "Send"))

    def _sync_models(self) -> None:
        prov = self.provider_var.get()
        models = list(PROVIDER_MODELS.get(prov, []))
        if prov == "ollama":
            detected = list_ollama_models(self.cfg.get("ollama_url", "http://127.0.0.1:11434"))
            for m in detected:
                if m not in models:
                    models.append(m)
        self.cb_model["values"] = models
        current = resolve_model(self.cfg, prov)
        self.model_var.set(current if current in models else models[0])

    def _on_provider_changed(self, _event=None) -> None:
        self.cfg["provider"] = self.provider_var.get()
        self._sync_models()
        self.cfg["models"][self.cfg["provider"]] = self.model_var.get()
        save_config(self.cfg)

    def _on_model_changed(self, _event=None) -> None:
        self.cfg["models"][self.provider_var.get()] = self.model_var.get()
        save_config(self.cfg)

    def _on_lang_changed(self, _event=None) -> None:
        self.cfg["language"] = self.lang_var.get()
        save_config(self.cfg)
        self._apply_ui_strings()

    def _open_keys_dialog(self) -> None:
        cli_s = self.catalog.get("cli", {})
        win = tk.Toplevel(self.root)
        win.title(cli_s.get("gui_keys_title", "ماہی Assistant — API Keys & Local Phantom"))
        win.geometry("460x290")
        win.configure(bg=BG_ABYSS)

        entries: dict[str, tk.Entry] = {}
        fields = [
            ("Gemini API Key (GEMINI_API_KEY)", "gemini", self.cfg["api_keys"].get("gemini", ""), True),
            ("Anthropic Key (ANTHROPIC_API_KEY)", "claude", self.cfg["api_keys"].get("claude", ""), True),
            ("DeepSeek Key (DEEPSEEK_API_KEY)", "deepseek", self.cfg["api_keys"].get("deepseek", ""), True),
            ("Local Phantom / Ollama URL", "ollama_url", self.cfg.get("ollama_url", "http://127.0.0.1:11434"), False),
        ]

        for label, key, val, secret in fields:
            tk.Label(win, text=label, bg=BG_ABYSS, fg=TEXT_MUTED, font=("Noto Sans", 9)).pack(anchor="w", padx=16, pady=(8, 2))
            ent = tk.Entry(win, bg=BG_INPUT, fg=TEXT_MAIN, insertbackground=ACCENT_CYAN, relief="flat", show="*" if secret else "")
            ent.insert(0, val)
            ent.pack(fill="x", padx=16, ipady=4)
            entries[key] = ent

        def save_and_close() -> None:
            self.cfg["api_keys"]["gemini"] = entries["gemini"].get().strip()
            self.cfg["api_keys"]["claude"] = entries["claude"].get().strip()
            self.cfg["api_keys"]["deepseek"] = entries["deepseek"].get().strip()
            self.cfg["ollama_url"] = entries["ollama_url"].get().strip() or "http://127.0.0.1:11434"
            save_config(self.cfg)
            self._sync_models()
            win.destroy()

        tk.Button(
            win,
            text=cli_s.get("gui_save", "Save Configuration"),
            command=save_and_close,
            bg=ACCENT_CYAN,
            fg=BG_ABYSS,
            font=("Noto Sans", 10, "bold"),
            relief="flat",
            padx=16,
            pady=6,
        ).pack(pady=14)

    def _confirm_destructive_gui(self, command: str) -> bool:
        result = {"ok": False}
        done = threading.Event()
        prompt_text = self.catalog.get("cli", {}).get("confirm_destructive", "Allow execution?")

        def ask() -> None:
            result["ok"] = messagebox.askyesno(
                "ماہی Safety Gate",
                f"{prompt_text}\n\n{command}",
                parent=self.root,
            )
            done.set()

        self.root.after(0, ask)
        done.wait()
        return result["ok"]

    def _append_chat(self, sender: str, text: str, tag: str | None = None) -> None:
        self.transcript.configure(state="normal")
        self.transcript.insert("end", f"{sender}:\n", "sender")
        self.transcript.insert("end", f"{text}\n\n", tag or "")
        self.transcript.see("end")
        self.transcript.configure(state="disabled")

    def _append_log_threadsafe(self, msg: str) -> None:
        def _do() -> None:
            self.transcript.configure(state="normal")
            self.transcript.insert("end", f"  {msg}\n", "log")
            self.transcript.see("end")
            self.transcript.configure(state="disabled")

        self.root.after(0, _do)

    def _on_kill_switch(self) -> None:
        trigger_kill_switch()
        self.agent.stop()
        msg = self.catalog.get("notifications", {}).get(
            "kill_switch",
            "Emergency Kill-Switch activated! Autonomous execution halted.",
        )
        self._append_chat("SYSTEM", msg, tag="error")

    def _on_send(self) -> None:
        prompt = self.entry.get().strip()
        if not prompt:
            return
        self.entry.delete(0, "end")
        clear_kill_switch()
        self._append_chat("You", prompt)
        self.send_btn.configure(state="disabled", text="...")

        mode = self.mode_var.get()
        prov = self.provider_var.get()
        model = self.model_var.get()
        lang = self.lang_var.get()
        send_label = self.catalog.get("cli", {}).get("gui_send", "Send")

        def run_task() -> None:
            try:
                if mode == "chat":
                    reply = self.agent.chat(prompt, provider_override=prov, model_override=model, language_override=lang)
                else:
                    reply = self.agent.run_autonomous(
                        prompt,
                        mode=mode,
                        provider_override=prov,
                        model_override=model,
                        language_override=lang,
                    )
                self.root.after(0, lambda: self._append_chat(f"ماہی ({prov}/{model})", reply))
            except Exception as exc:
                self.root.after(0, lambda e=exc: self._append_chat("Error", str(e), tag="error"))
            finally:
                self.root.after(0, lambda: self.send_btn.configure(state="normal", text=send_label))

        self.worker = threading.Thread(target=run_task, daemon=True)
        self.worker.start()


def main() -> None:
    if not os.environ.get("DISPLAY"):
        print("[ماہی Assistant] No DISPLAY detected; launch 'mahi-agent' for Pure CLI mode.")
        sys.exit(1)
    root = tk.Tk()
    MahiAssistantGUI(root)
    root.mainloop()


if __name__ == "__main__":
    main()
