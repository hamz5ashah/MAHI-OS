"""
Additive Custom / Personal Tool Registry for ماہی Assistant.

Allows users and extensions to register typed tools programmatically or via
declarative JSON manifests in ~/.config/mahi-assistant/tools/*.json WITHOUT
creating a backdoor around agent.py's destructive-command safety filter:
  - Custom tools CANNOT override reserved built-in actions (shell, done, click, ...).
  - Declarative JSON tools execute a fixed executable with shell=False, reject
    shell/script interpreters (bash, sh, python3, sudo, env, ...), validate every
    parameter against a strict regex, and run the rendered command through the
    agent's safety_checker before execution.
  - Every custom tool declares `read_only` and `requires_confirmation` so the
    `--auto` trust boundary can gate mutating/network-active tools.
"""
from __future__ import annotations

import json
import re
import shlex
import subprocess
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable

RESERVED_ACTIONS = frozenset(
    {
        "shell",
        "done",
        "click",
        "double_click",
        "right_click",
        "move",
        "type",
        "hotkey",
        "scroll",
        "ocr",
        "screenshot",
    }
)

TOOL_NAME_RE = re.compile(r"^[a-z][a-z0-9_-]{1,40}$")
DEFAULT_ARG_PATTERN = re.compile(r"^[A-Za-z0-9._:/@+=-]{1,256}$")

# Declarative tools may NEVER invoke shells, generic script interpreters, or
# privilege-escalation wrappers — otherwise a JSON manifest would become an
# unrestricted shell execution backdoor.
FORBIDDEN_DECLARATIVE_BINARIES = frozenset(
    {
        "sh",
        "bash",
        "zsh",
        "dash",
        "fish",
        "ksh",
        "csh",
        "tcsh",
        "ash",
        "python",
        "python3",
        "perl",
        "ruby",
        "node",
        "nodejs",
        "php",
        "lua",
        "awk",
        "gawk",
        "mawk",
        "sudo",
        "su",
        "doas",
        "pkexec",
        "env",
        "xargs",
        "eval",
        "exec",
        "nohup",
        "timeout",
    }
)


@dataclass
class AgentTool:
    name: str
    description: str
    parameters: dict[str, dict[str, Any]]
    handler: Callable[[dict[str, Any]], str]
    read_only: bool = True
    requires_confirmation: bool = False
    source: str = "custom"


class ToolRegistry:
    """Safe, additive registry of personal/custom tools for MahiAgent."""

    def __init__(self, safety_checker: Callable[[str], bool] | None = None) -> None:
        self._tools: dict[str, AgentTool] = {}
        self._safety_checker = safety_checker or (lambda _cmd: False)

    def register(self, tool: AgentTool) -> None:
        name = tool.name.strip().lower()
        if not TOOL_NAME_RE.match(name):
            raise ValueError(
                f"Invalid tool name '{tool.name}'. Use lowercase letters, digits, '_' or '-' (2-41 chars, starting with a letter)."
            )
        if name in RESERVED_ACTIONS:
            raise ValueError(f"Tool name '{name}' is reserved by built-in agent actions and cannot be overridden.")
        if not callable(tool.handler):
            raise ValueError(f"Tool '{name}' handler must be callable.")
        tool.name = name
        self._tools[name] = tool

    def unregister(self, name: str) -> bool:
        return self._tools.pop(name.strip().lower(), None) is not None

    def get(self, name: str) -> AgentTool | None:
        return self._tools.get(name.strip().lower())

    def list_tools(self) -> list[AgentTool]:
        return [self._tools[k] for k in sorted(self._tools)]

    def prompt_schema_lines(self) -> str:
        if not self._tools:
            return ""
        lines: list[str] = []
        for tool in self.list_tools():
            params = ", ".join(
                f'"{pname}": "<{meta.get("description", "value")}>"'
                for pname, meta in tool.parameters.items()
            )
            ro_tag = "read-only" if tool.read_only else "mutating/requires-confirm"
            lines.append(
                f'  {{"action":"{tool.name}","args":{{{params}}},"reason":"..."}}  # [{ro_tag}] {tool.description}'
            )
        return "\n".join(lines) + "\n"

    def register_declarative_spec(self, spec: dict[str, Any], source: str = "declarative") -> AgentTool:
        """Validate and register a declarative argv-template tool (shell=False)."""
        name = str(spec.get("name", "")).strip().lower()
        description = str(spec.get("description", "")).strip()
        argv_template = spec.get("argv")
        if not name or not description:
            raise ValueError("Declarative tool spec requires non-empty 'name' and 'description'.")
        if not isinstance(argv_template, list) or not argv_template or not all(isinstance(x, str) and x for x in argv_template):
            raise ValueError(f"Declarative tool '{name}' requires a non-empty string list 'argv'.")

        binary_token = argv_template[0]
        if "{" in binary_token or "}" in binary_token:
            raise ValueError(f"Declarative tool '{name}' executable (argv[0]) cannot be parameterized.")
        binary_base = Path(binary_token).name.lower()
        if binary_base in FORBIDDEN_DECLARATIVE_BINARIES:
            raise ValueError(
                f"Declarative tool '{name}' rejected: executable '{binary_base}' is a shell/interpreter/wrapper and cannot be used in declarative tools."
            )

        raw_params = spec.get("parameters", {})
        if not isinstance(raw_params, dict):
            raise ValueError(f"Declarative tool '{name}' 'parameters' must be a JSON object.")

        compiled_validators: dict[str, re.Pattern[str]] = {}
        param_meta: dict[str, dict[str, Any]] = {}
        for pname, meta in raw_params.items():
            if not re.match(r"^[a-zA-Z_][a-zA-Z0-9_]{0,31}$", str(pname)):
                raise ValueError(f"Invalid parameter name '{pname}' in tool '{name}'.")
            meta_dict = meta if isinstance(meta, dict) else {"description": str(meta)}
            pat_str = meta_dict.get("pattern")
            compiled_validators[pname] = re.compile(pat_str) if pat_str else DEFAULT_ARG_PATTERN
            param_meta[pname] = meta_dict

        # Verify every placeholder in argv is declared in parameters
        placeholders = set()
        for tok in argv_template[1:]:
            for match in re.finditer(r"\{([a-zA-Z_][a-zA-Z0-9_]*)\}", tok):
                placeholders.add(match.group(1))
        undeclared = placeholders - set(param_meta.keys())
        if undeclared:
            raise ValueError(f"Declarative tool '{name}' uses undeclared argv placeholders: {sorted(undeclared)}")

        timeout = max(1, min(int(spec.get("timeout", 30)), 120))
        read_only = bool(spec.get("read_only", False))
        requires_confirmation = bool(spec.get("requires_confirmation", not read_only))
        safety_checker = self._safety_checker

        def _handler(args: dict[str, Any]) -> str:
            if not isinstance(args, dict):
                return "[ERROR] Tool arguments must be a JSON object."
            rendered_values: dict[str, str] = {}
            for pname, regex in compiled_validators.items():
                if pname not in args:
                    return f"[ERROR] Missing required argument '{pname}' for tool '{name}'."
                val = str(args[pname])
                if "\x00" in val or "\n" in val or "\r" in val:
                    return f"[BLOCKED] Control characters are not permitted in argument '{pname}'."
                if not regex.fullmatch(val):
                    return f"[BLOCKED] Argument '{pname}' value {val!r} failed validation pattern."
                rendered_values[pname] = val

            argv = [argv_template[0]]
            for tok in argv_template[1:]:
                argv.append(re.sub(r"\{([a-zA-Z_][a-zA-Z0-9_]*)\}", lambda m: rendered_values[m.group(1)], tok))

            joined = shlex.join(argv)
            if safety_checker(joined):
                return f"[BLOCKED] Declarative tool '{name}' produced a destructive command and was rejected by the safety filter."

            try:
                proc = subprocess.run(argv, capture_output=True, text=True, timeout=timeout, shell=False)
                combined = (proc.stdout + ("\n" + proc.stderr if proc.stderr else "")).strip()
                if len(combined) > 6000:
                    combined = combined[:6000] + "\n...[output truncated]..."
                return f"exit_code={proc.returncode}\n{combined}"
            except FileNotFoundError:
                return f"exit_code=127\n[ERROR] Executable '{argv[0]}' not found."
            except subprocess.TimeoutExpired:
                return f"exit_code=124\n[ERROR] Tool '{name}' timed out after {timeout}s."
            except Exception as exc:
                return f"exit_code=1\n[ERROR] Tool '{name}' failed: {exc}"

        tool = AgentTool(
            name=name,
            description=description,
            parameters=param_meta,
            handler=_handler,
            read_only=read_only,
            requires_confirmation=requires_confirmation,
            source=source,
        )
        self.register(tool)
        return tool

    def load_declarative_dir(self, tools_dir: Path) -> list[str]:
        """Load all valid *.json tool manifests from tools_dir; return warning messages for skipped files."""
        warnings: list[str] = []
        if not tools_dir.is_dir():
            return warnings
        for path in sorted(tools_dir.glob("*.json")):
            try:
                spec = json.loads(path.read_text(encoding="utf-8"))
                if not isinstance(spec, dict):
                    warnings.append(f"{path.name}: top-level JSON must be an object")
                    continue
                self.register_declarative_spec(spec, source=str(path))
            except Exception as exc:
                warnings.append(f"{path.name}: {exc}")
        return warnings
