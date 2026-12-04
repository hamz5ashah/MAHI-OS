"""
Shared Tri-Lingual i18n loader for ماہی Assistant (CLI, GUI, and Agent).
Reads /opt/mahi-i18n/{en,ur,roman-ur}.json (or repository fallback during tests)
and resolves 'auto' against ~/.config/mahi/lang and $MAHI_LANG.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any

VALID_LANGS = ("en", "ur", "roman-ur")
DEFAULT_I18N_DIR = Path(os.environ.get("MAHI_I18N_DIR", "/opt/mahi-i18n"))
LANG_STATE_FILE = Path.home() / ".config" / "mahi" / "lang"


def resolve_ui_language(lang_setting: str | None = None, state_file: Path | None = None) -> str:
    """Resolve an effective UI language code ('en' | 'ur' | 'roman-ur')."""
    if lang_setting in VALID_LANGS:
        return str(lang_setting)
    env_lang = os.environ.get("MAHI_LANG", "").strip()
    if env_lang in VALID_LANGS:
        return env_lang
    st = state_file or LANG_STATE_FILE
    if st.exists():
        try:
            saved = st.read_text(encoding="utf-8").strip()
            if saved in VALID_LANGS:
                return saved
        except OSError:
            pass
    return "en"


def load_ui_catalog(
    lang_setting: str | None = None,
    i18n_dir: Path | None = None,
    state_file: Path | None = None,
) -> dict[str, Any]:
    """Load the tri-lingual JSON catalog for the effective UI language."""
    code = resolve_ui_language(lang_setting, state_file=state_file)
    base = i18n_dir or DEFAULT_I18N_DIR
    path = base / f"{code}.json"
    if not path.exists():
        # Repository fallback during unit tests outside the live chroot
        alt = Path(__file__).resolve().parent.parent / "mahi-i18n" / f"{code}.json"
        if alt.exists():
            path = alt
    if path.exists():
        try:
            return json.loads(path.read_text(encoding="utf-8"))
        except Exception:
            pass
    return {
        "code": code,
        "direction": "rtl" if code == "ur" else "ltr",
        "notifications": {},
        "menu": {},
        "cli": {},
    }
