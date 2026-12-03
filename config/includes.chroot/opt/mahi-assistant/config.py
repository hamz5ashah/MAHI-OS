"""
Configuration & persistent settings for ماہی Assistant.
Stored in ~/.config/mahi-assistant/config.json with environment variable overrides.
"""
from __future__ import annotations

import json
import os
from copy import deepcopy
from pathlib import Path
from typing import Any

CONFIG_DIR = Path.home() / ".config" / "mahi-assistant"
CONFIG_PATH = CONFIG_DIR / "config.json"

PROVIDER_MODELS: dict[str, list[str]] = {
    "gemini": ["gemini-2.5-pro", "gemini-2.5-flash"],
    "claude": ["claude-sonnet-4-6", "claude-opus-4-6"],
    "deepseek": ["deepseek-chat", "deepseek-reasoner"],
    "ollama": ["qwen2.5-vl", "qwen2.5-coder", "llama3.2-vision"],
}

DEFAULT_CONFIG: dict[str, Any] = {
    "provider": "gemini",
    "models": {
        "gemini": "gemini-2.5-pro",
        "claude": "claude-sonnet-4-6",
        "deepseek": "deepseek-chat",
        "ollama": "qwen2.5-coder",
    },
    "api_keys": {
        "gemini": "",
        "claude": "",
        "deepseek": "",
    },
    "ollama_url": "http://127.0.0.1:11434",
    "language": "auto",  # auto | en | ur | roman-ur
    "confirm_destructive": True,
    "max_steps": 12,
}

ENV_KEY_MAP = {
    "gemini": "GEMINI_API_KEY",
    "claude": "ANTHROPIC_API_KEY",
    "deepseek": "DEEPSEEK_API_KEY",
}


def load_config(path: Path | None = None) -> dict[str, Any]:
    cfg_path = path or CONFIG_PATH
    cfg = deepcopy(DEFAULT_CONFIG)
    if cfg_path.exists():
        try:
            saved = json.loads(cfg_path.read_text(encoding="utf-8"))
            for k, v in saved.items():
                if isinstance(v, dict) and isinstance(cfg.get(k), dict):
                    cfg[k].update(v)
                else:
                    cfg[k] = v
        except Exception:
            pass
    return cfg


def save_config(cfg: dict[str, Any], path: Path | None = None) -> None:
    cfg_path = path or CONFIG_PATH
    cfg_path.parent.mkdir(parents=True, exist_ok=True)
    cfg_path.write_text(json.dumps(cfg, indent=2, ensure_ascii=False), encoding="utf-8")
    try:
        os.chmod(cfg_path, 0o600)
    except OSError:
        pass


def resolve_api_key(cfg: dict[str, Any], provider: str) -> str:
    env_var = ENV_KEY_MAP.get(provider)
    if env_var and os.environ.get(env_var):
        return os.environ[env_var].strip()
    return str(cfg.get("api_keys", {}).get(provider, "")).strip()


def resolve_model(cfg: dict[str, Any], provider: str, override: str | None = None) -> str:
    if override:
        return override
    models = cfg.get("models", {})
    if provider in models and models[provider]:
        return str(models[provider])
    return PROVIDER_MODELS.get(provider, ["gemini-2.5-flash"])[0]
