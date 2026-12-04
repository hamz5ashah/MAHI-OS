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
TOOLS_DIR = CONFIG_DIR / "tools"

# Canonical provider -> current verified models (checked Dec 2026):
# - Gemini: ai.google.dev/gemini-api/docs/models (2.5-pro/2.5-flash deprecated)
# - DeepSeek: api-docs.deepseek.com (deepseek-chat/reasoner retired 24 Jul 2026;
#   replaced by deepseek-flash and deepseek-v4-pro)
# - Local Phantom (Ollama-compatible, port 11434): pulls from registry.ollama.ai
#   where the vision repo is `qwen2.5vl` (no hyphen; `qwen2.5-vl` returns HTTP 404)
PROVIDER_MODELS: dict[str, list[str]] = {
    "gemini": ["gemini-4-neon", "gemini-4-hydrogen", "gemini-4-carbon", "gemini-3.1-flash-lite"],
    "claude": ["claude-sonnet-4-6", "claude-opus-4-6"],
    "deepseek": ["deepseek-flash", "deepseek-v4-pro"],
    "ollama": ["qwen2.5vl", "qwen2.5-coder", "llama3.2-vision"],
}

# Friendly aliases accepted by CLI/REPL/API calls
PROVIDER_ALIASES: dict[str, str] = {
    "phantom": "ollama",
}

# Saved configs from earlier Mahi OS builds are auto-migrated off retired/404 model IDs
DEPRECATED_MODEL_MIGRATIONS: dict[str, str] = {
    "gemini-2.5-pro": "gemini-4-neon",
    "gemini-2.5-flash": "gemini-4-hydrogen",
    "deepseek-chat": "deepseek-flash",
    "deepseek-reasoner": "deepseek-v4-pro",
    "qwen2.5-vl": "qwen2.5vl",
}

VALID_AUTO_POLICIES = ("read_only", "confirm_all", "unrestricted_non_destructive")

DEFAULT_CONFIG: dict[str, Any] = {
    "provider": "gemini",
    "models": {
        "gemini": "gemini-4-neon",
        "claude": "claude-sonnet-4-6",
        "deepseek": "deepseek-flash",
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
    "auto_policy": "read_only",  # read_only | confirm_all | unrestricted_non_destructive
    "max_steps": 12,
}

ENV_KEY_MAP = {
    "gemini": "GEMINI_API_KEY",
    "claude": "ANTHROPIC_API_KEY",
    "deepseek": "DEEPSEEK_API_KEY",
}


def normalize_provider(provider: str) -> str:
    p = provider.strip().lower()
    return PROVIDER_ALIASES.get(p, p)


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

    cfg["provider"] = normalize_provider(str(cfg.get("provider", "gemini")))
    if cfg.get("auto_policy") not in VALID_AUTO_POLICIES:
        cfg["auto_policy"] = "read_only"

    # Migrate retired/broken model names from older config.json files
    models = cfg.get("models", {})
    if isinstance(models, dict):
        for prov, mname in list(models.items()):
            if isinstance(mname, str) and mname in DEPRECATED_MODEL_MIGRATIONS:
                models[prov] = DEPRECATED_MODEL_MIGRATIONS[mname]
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
    prov = normalize_provider(provider)
    env_var = ENV_KEY_MAP.get(prov)
    if env_var and os.environ.get(env_var):
        return os.environ[env_var].strip()
    return str(cfg.get("api_keys", {}).get(prov, "")).strip()


def resolve_model(cfg: dict[str, Any], provider: str, override: str | None = None) -> str:
    prov = normalize_provider(provider)
    if override:
        return override
    models = cfg.get("models", {})
    if prov in models and models[prov]:
        mname = str(models[prov])
        return DEPRECATED_MODEL_MIGRATIONS.get(mname, mname)
    return PROVIDER_MODELS.get(prov, ["gemini-4-neon"])[0]
