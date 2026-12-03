"""
Hot-Switchable Multi-Provider LLM Engine for ماہی Assistant.
Supports:
  1. Google Gemini      (gemini-2.5-pro, gemini-2.5-flash)
  2. Anthropic Claude   (claude-sonnet-4-6, claude-opus-4-6 + Computer Use schema)
  3. DeepSeek           (deepseek-chat, deepseek-reasoner)
  4. Local Ollama       (http://127.0.0.1:11434 — qwen2.5-vl, qwen2.5-coder, llama3.2-vision)
Uses Python standard library HTTP so zero brittle SDK version conflicts occur in Debian live images.
"""
from __future__ import annotations

import base64
import json
import urllib.error
import urllib.request
from dataclasses import dataclass
from typing import Any

from config import resolve_api_key, resolve_model


@dataclass
class ProviderResponse:
    text: str
    provider: str
    model: str
    raw: dict[str, Any]


def _http_post_json(url: str, payload: dict[str, Any], headers: dict[str, str], timeout: int = 120) -> dict[str, Any]:
    data = json.dumps(payload).encode("utf-8")
    req_headers = {"Content-Type": "application/json", "Accept": "application/json", **headers}
    req = urllib.request.Request(url, data=data, headers=req_headers, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return json.loads(resp.read().decode("utf-8", errors="replace"))
    except urllib.error.HTTPError as exc:
        body = exc.read().decode("utf-8", errors="replace")
        raise RuntimeError(f"Provider HTTP {exc.code} from {url}: {body[:500]}") from exc
    except urllib.error.URLError as exc:
        raise RuntimeError(f"Network error contacting {url}: {exc.reason}") from exc


def build_gemini_payload(
    messages: list[dict[str, str]],
    system_prompt: str,
    screenshot_b64: str | None = None,
) -> dict[str, Any]:
    contents: list[dict[str, Any]] = []
    for idx, msg in enumerate(messages):
        role = "model" if msg["role"] == "assistant" else "user"
        parts: list[dict[str, Any]] = [{"text": msg["content"]}]
        if screenshot_b64 and role == "user" and idx == len(messages) - 1:
            parts.append({"inline_data": {"mime_type": "image/png", "data": screenshot_b64}})
        contents.append({"role": role, "parts": parts})
    return {
        "system_instruction": {"parts": [{"text": system_prompt}]},
        "contents": contents,
        "generationConfig": {"temperature": 0.25},
    }


def build_claude_payload(
    model: str,
    messages: list[dict[str, str]],
    system_prompt: str,
    screenshot_b64: str | None = None,
    enable_computer_use: bool = False,
    screen_size: tuple[int, int] = (1280, 720),
) -> dict[str, Any]:
    claude_msgs: list[dict[str, Any]] = []
    for idx, msg in enumerate(messages):
        role = "assistant" if msg["role"] == "assistant" else "user"
        if screenshot_b64 and role == "user" and idx == len(messages) - 1:
            content: Any = [
                {
                    "type": "image",
                    "source": {"type": "base64", "media_type": "image/png", "data": screenshot_b64},
                },
                {"type": "text", "text": msg["content"]},
            ]
        else:
            content = msg["content"]
        claude_msgs.append({"role": role, "content": content})

    payload: dict[str, Any] = {
        "model": model,
        "max_tokens": 2048,
        "system": system_prompt,
        "messages": claude_msgs,
    }
    if enable_computer_use:
        payload["tools"] = [
            {
                "type": "computer_20250124",
                "name": "computer",
                "display_width_px": screen_size[0],
                "display_height_px": screen_size[1],
                "display_number": 0,
            }
        ]
    return payload


def build_deepseek_payload(
    model: str,
    messages: list[dict[str, str]],
    system_prompt: str,
) -> dict[str, Any]:
    ds_msgs = [{"role": "system", "content": system_prompt}]
    for msg in messages:
        ds_msgs.append({"role": msg["role"], "content": msg["content"]})
    payload: dict[str, Any] = {
        "model": model,
        "messages": ds_msgs,
        "stream": False,
    }
    if model != "deepseek-reasoner":
        payload["temperature"] = 0.25
    return payload


def build_ollama_payload(
    model: str,
    messages: list[dict[str, str]],
    system_prompt: str,
    screenshot_b64: str | None = None,
) -> dict[str, Any]:
    ol_msgs: list[dict[str, Any]] = [{"role": "system", "content": system_prompt}]
    for idx, msg in enumerate(messages):
        entry: dict[str, Any] = {"role": msg["role"], "content": msg["content"]}
        if screenshot_b64 and msg["role"] == "user" and idx == len(messages) - 1:
            entry["images"] = [screenshot_b64]
        ol_msgs.append(entry)
    return {
        "model": model,
        "messages": ol_msgs,
        "stream": False,
    }


def list_ollama_models(ollama_url: str = "http://127.0.0.1:11434") -> list[str]:
    url = f"{ollama_url.rstrip('/')}/api/tags"
    try:
        with urllib.request.urlopen(url, timeout=3) as resp:
            data = json.loads(resp.read().decode("utf-8", errors="replace"))
            return [m.get("name", "") for m in data.get("models", []) if m.get("name")]
    except Exception:
        return []


def encode_image_file(image_path: str) -> str:
    with open(image_path, "rb") as fh:
        return base64.b64encode(fh.read()).decode("ascii")


def call_provider(
    cfg: dict[str, Any],
    messages: list[dict[str, str]],
    system_prompt: str,
    provider_override: str | None = None,
    model_override: str | None = None,
    screenshot_b64: str | None = None,
    enable_computer_use: bool = False,
    screen_size: tuple[int, int] = (1280, 720),
) -> ProviderResponse:
    provider = (provider_override or cfg.get("provider", "gemini")).lower()
    model = resolve_model(cfg, provider, model_override)

    if provider == "gemini":
        api_key = resolve_api_key(cfg, "gemini")
        if not api_key:
            raise RuntimeError("GEMINI_API_KEY is not set. Export GEMINI_API_KEY or configure via GUI / '/key gemini <key>'.")
        url = f"https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={api_key}"
        payload = build_gemini_payload(messages, system_prompt, screenshot_b64)
        raw = _http_post_json(url, payload, headers={})
        candidates = raw.get("candidates", [])
        parts = candidates[0].get("content", {}).get("parts", []) if candidates else []
        text = "\n".join(p.get("text", "") for p in parts if "text" in p).strip()
        return ProviderResponse(text=text, provider=provider, model=model, raw=raw)

    if provider == "claude":
        api_key = resolve_api_key(cfg, "claude")
        if not api_key:
            raise RuntimeError("ANTHROPIC_API_KEY is not set. Export ANTHROPIC_API_KEY or configure via GUI / '/key claude <key>'.")
        url = "https://api.anthropic.com/v1/messages"
        payload = build_claude_payload(
            model,
            messages,
            system_prompt,
            screenshot_b64=screenshot_b64,
            enable_computer_use=enable_computer_use,
            screen_size=screen_size,
        )
        headers = {
            "x-api-key": api_key,
            "anthropic-version": "2023-06-01",
        }
        if enable_computer_use:
            headers["anthropic-beta"] = "computer-use-2025-01-24"
        raw = _http_post_json(url, payload, headers=headers)
        blocks = raw.get("content", [])
        texts: list[str] = []
        for blk in blocks:
            if blk.get("type") == "text":
                texts.append(blk.get("text", ""))
            elif blk.get("type") == "tool_use":
                texts.append(json.dumps({"claude_tool_use": blk}, ensure_ascii=False))
        return ProviderResponse(text="\n".join(texts).strip(), provider=provider, model=model, raw=raw)

    if provider == "deepseek":
        api_key = resolve_api_key(cfg, "deepseek")
        if not api_key:
            raise RuntimeError("DEEPSEEK_API_KEY is not set. Export DEEPSEEK_API_KEY or configure via GUI / '/key deepseek <key>'.")
        url = "https://api.deepseek.com/chat/completions"
        payload = build_deepseek_payload(model, messages, system_prompt)
        raw = _http_post_json(url, payload, headers={"Authorization": f"Bearer {api_key}"})
        choices = raw.get("choices", [])
        text = choices[0].get("message", {}).get("content", "").strip() if choices else ""
        return ProviderResponse(text=text, provider=provider, model=model, raw=raw)

    if provider == "ollama":
        ollama_url = str(cfg.get("ollama_url", "http://127.0.0.1:11434")).rstrip("/")
        url = f"{ollama_url}/api/chat"
        payload = build_ollama_payload(model, messages, system_prompt, screenshot_b64)
        raw = _http_post_json(url, payload, headers={}, timeout=180)
        text = raw.get("message", {}).get("content", "").strip()
        return ProviderResponse(text=text, provider=provider, model=model, raw=raw)

    raise RuntimeError(f"Unknown provider '{provider}'. Supported: gemini, claude, deepseek, ollama.")
