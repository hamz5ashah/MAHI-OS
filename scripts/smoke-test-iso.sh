#!/usr/bin/env bash
# ==============================================================================
# ماہی (mahi.iso) — Headless QEMU Runtime ISO Smoke Test (CI-Ready)
#
# Boots mahi.iso headless under QEMU (--cli serial console, COM1 115200 8N1),
# selects "ماہی Live (Pure CLI / Headless)" in GRUB, logs into the live session
# as mahi/mahi, and asserts:
#   1. Live boot reaches serial login prompt (`mahi login:`)
#   2. `sudo -n true` works passwordless for `mahi` in the live session
#   3. `ufw status verbose` is active with `Default: deny (incoming)`
#   4. `ssh.service` is disabled and inactive
#   5. `passwd -S root` reports `root L` (root account locked)
#   6. `mahi-lang --set ur` succeeds (`mahi-lang --current` == `ur`, RTL env set)
#
# Exit codes:
#   0  All assertions passed
#   1  Missing prerequisite/ISO, boot timeout, or one or more assertions failed
# ==============================================================================
set -Eeuo pipefail

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ISO_PATH="${PROJECT_ROOT}/mahi.iso"
TIMEOUT_SEC="240"
RAM_MB="2048"
CPUS="2"
UEFI_MODE=0
LOG_PATH=""

usage() {
    cat <<'EOF'
Usage: ./scripts/smoke-test-iso.sh [OPTIONS]

Options:
  --iso <path>       Path to mahi.iso (default: ./mahi.iso)
  --timeout <sec>    Overall boot + assertion timeout in seconds (default: 240)
  --ram <MB>         Guest RAM in MB (default: 2048)
  --cpus <N>         Guest vCPU count (default: 2)
  --uefi             Boot via OVMF UEFI firmware instead of SeaBIOS
  --log <path>       Save full raw serial console transcript to file
  -h, --help         Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --iso) ISO_PATH="$2"; shift 2 ;;
        --timeout) TIMEOUT_SEC="$2"; shift 2 ;;
        --ram) RAM_MB="$2"; shift 2 ;;
        --cpus) CPUS="$2"; shift 2 ;;
        --uefi) UEFI_MODE=1; shift ;;
        --log) LOG_PATH="$2"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "[ERROR] Unknown option: $1" >&2; usage >&2; exit 1 ;;
    esac
done

if ! command -v qemu-system-x86_64 >/dev/null 2>&1; then
    echo "[FAIL] qemu-system-x86_64 not found. Install qemu-system-x86." >&2
    exit 1
fi

if ! command -v python3 >/dev/null 2>&1; then
    echo "[FAIL] python3 not found." >&2
    exit 1
fi

if [[ ! -f "${ISO_PATH}" ]]; then
    echo "[FAIL] ISO not found: ${ISO_PATH}" >&2
    echo "       Build it first on a Debian 12/13 host with: sudo ./build.sh" >&2
    exit 1
fi

OVMF_CODE=""
if [[ "${UEFI_MODE}" -eq 1 ]]; then
    for candidate in /usr/share/OVMF/OVMF_CODE_4M.fd \
                     /usr/share/OVMF/OVMF_CODE.fd \
                     /usr/share/ovmf/OVMF.fd; do
        if [[ -f "${candidate}" ]]; then
            OVMF_CODE="${candidate}"
            break
        fi
    done
    if [[ -z "${OVMF_CODE}" ]]; then
        echo "[FAIL] --uefi requested but OVMF firmware not found (install package 'ovmf')." >&2
        exit 1
    fi
fi

exec python3 - "${ISO_PATH}" "${TIMEOUT_SEC}" "${RAM_MB}" "${CPUS}" "${OVMF_CODE}" "${LOG_PATH}" <<'PYEOF'
import os
import pty
import re
import select
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

iso_path = sys.argv[1]
timeout_sec = int(sys.argv[2])
ram_mb = sys.argv[3]
cpus = sys.argv[4]
ovmf_code = sys.argv[5]
log_path = sys.argv[6]

ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b[@-Z\\-_]")


def strip_ansi(text: str) -> str:
    return ANSI_RE.sub("", text).replace("\r", "")


class SerialHarness:
    def __init__(self, cmd: list[str], total_timeout: int, log_file: str):
        self.master_fd, self.slave_fd = pty.openpty()
        self.proc = subprocess.Popen(
            cmd,
            stdin=self.slave_fd,
            stdout=self.slave_fd,
            stderr=self.slave_fd,
            close_fds=True,
        )
        os.close(self.slave_fd)
        self.deadline = time.monotonic() + total_timeout
        self.raw_buf = ""
        self.clean_buf = ""
        self.log_fh = open(log_file, "w", encoding="utf-8", errors="replace") if log_file else None

    def _read_once(self, wait: float = 0.25) -> bool:
        r, _, _ = select.select([self.master_fd], [], [], wait)
        if not r:
            return False
        try:
            chunk = os.read(self.master_fd, 4096)
        except OSError:
            return False
        if not chunk:
            return False
        text = chunk.decode("utf-8", errors="replace")
        self.raw_buf += text
        self.clean_buf += strip_ansi(text)
        if self.log_fh:
            self.log_fh.write(text)
            self.log_fh.flush()
        return True

    def send(self, data: bytes) -> None:
        os.write(self.master_fd, data)

    def wait_for(self, pattern: str, step_timeout: float, start_pos: int = 0) -> re.Match | None:
        regex = re.compile(pattern, re.MULTILINE)
        limit = min(self.deadline, time.monotonic() + step_timeout)
        while time.monotonic() < limit:
            m = regex.search(self.clean_buf, start_pos)
            if m:
                return m
            if self.proc.poll() is not None:
                self._read_once(0.05)
                return regex.search(self.clean_buf, start_pos)
            self._read_once(0.25)
        return regex.search(self.clean_buf, start_pos)

    def run_cmd(self, tag: str, cmd: str, step_timeout: float = 20.0) -> tuple[int, str]:
        start_marker = f"__MAHI_START_{tag}__"
        end_marker = f"__MAHI_END_{tag}_RC="
        pos = len(self.clean_buf)
        line = f"printf '\\n{start_marker}\\n'; {cmd}; printf '\\n{end_marker}%d__\\n' $?\n"
        self.send(line.encode("utf-8"))
        m = self.wait_for(re.escape(end_marker) + r"(\d+)__", step_timeout, start_pos=pos)
        if not m:
            return -1, self.clean_buf[pos:]
        rc = int(m.group(1))
        segment = self.clean_buf[pos : m.start()]
        idx = segment.find(start_marker)
        body = segment[idx + len(start_marker) :].strip() if idx != -1 else segment.strip()
        return rc, body

    def close(self) -> None:
        try:
            if self.proc.poll() is None:
                self.proc.terminate()
                try:
                    self.proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    self.proc.kill()
                    self.proc.wait(timeout=5)
        finally:
            try:
                os.close(self.master_fd)
            except OSError:
                pass
            if self.log_fh:
                self.log_fh.close()


tmp_dir = tempfile.mkdtemp(prefix="mahi-smoke-")
qemu_cmd = [
    "qemu-system-x86_64",
    "-name", "mahi-smoke-test",
    "-machine", "type=q35",
    "-m", ram_mb,
    "-smp", cpus,
    "-cdrom", iso_path,
    "-boot", "order=d",
    "-device", "virtio-rng-pci",
    "-netdev", "user,id=net0",
    "-device", "virtio-net-pci,netdev=net0",
    "-nographic",
    "-serial", "stdio",
    "-monitor", "none",
    "-no-reboot",
    "-vga", "none",
]

kvm_enabled = os.access("/dev/kvm", os.R_OK | os.W_OK)
if kvm_enabled:
    qemu_cmd.extend(["-enable-kvm", "-cpu", "host"])
    print("[smoke] Acceleration: KVM (-cpu host)")
else:
    qemu_cmd.extend(["-cpu", "max"])
    print("[smoke] Acceleration: TCG software emulation (-cpu max; slower boot)")

step_scale = 1.0 if kvm_enabled else 2.5

if ovmf_code:
    qemu_cmd.extend(["-drive", f"if=pflash,format=raw,readonly=on,file={ovmf_code}"])
    vars_src = ovmf_code.replace("OVMF_CODE", "OVMF_VARS")
    if os.path.exists(vars_src):
        vars_copy = os.path.join(tmp_dir, "OVMF_VARS.fd")
        shutil.copyfile(vars_src, vars_copy)
        qemu_cmd.extend(["-drive", f"if=pflash,format=raw,file={vars_copy}"])
    print(f"[smoke] Firmware: UEFI ({ovmf_code})")
else:
    print("[smoke] Firmware: Legacy BIOS (SeaBIOS)")

print(f"[smoke] Booting {iso_path} (timeout={timeout_sec}s)...")
harness = SerialHarness(qemu_cmd, timeout_sec, log_path)
results: list[tuple[str, bool, str]] = []

try:
    # Step 1: Select GRUB entry #2 ("ماہی Live (Pure CLI / Headless)") once GRUB appears on serial
    grub_match = harness.wait_for(r"GNU GRUB|Pure CLI|Use the .* keys|boot:", step_timeout=45.0 * step_scale)
    if grub_match:
        print("[smoke] GRUB menu detected on serial; selecting entry #2 (Pure CLI / Headless)...")
        time.sleep(0.4)
        harness.send(b"\x1b[B")  # Down arrow to entry #2
        time.sleep(0.3)
        harness.send(b"\r")      # Boot selected entry
    else:
        print("[smoke] WARN: GRUB prompt not matched on serial within step timeout; continuing to wait for login...")

    # Step 2: Wait for serial login prompt
    login_match = harness.wait_for(r"mahi login:", step_timeout=max(60.0, timeout_sec - 60.0))
    if not login_match:
        results.append(("live_boot_login", False, "Timed out waiting for 'mahi login:' on serial"))
        raise RuntimeError("Live boot did not reach login prompt")
    results.append(("live_boot_login", True, "Reached 'mahi login:' on serial console"))

    # Authenticate as mahi / mahi
    harness.send(b"mahi\n")
    pw_match = harness.wait_for(r"Password:", step_timeout=20.0 * step_scale, start_pos=login_match.end())
    if not pw_match:
        results.append(("mahi_auth", False, "Did not receive Password: prompt"))
        raise RuntimeError("Login failed before password prompt")
    harness.send(b"mahi\n")

    # Wait for zsh initialization (compinit + neofetch banner) to reach prompt before running commands
    harness.wait_for(r"└─\$|mahi@mahi|\$\s*$", step_timeout=25.0 * step_scale, start_pos=pw_match.end())
    rc, who = harness.run_cmd("WHOAMI", "id -un", step_timeout=25.0 * step_scale)
    if rc != 0 or "mahi" not in who:
        results.append(("mahi_auth", False, f"Shell login failed (rc={rc}, out={who!r})"))
        raise RuntimeError("Authenticated shell check failed")
    results.append(("mahi_auth", True, "Logged in as user 'mahi'"))

    # Check 1: Passwordless sudo in live session
    rc, out = harness.run_cmd("SUDO", "sudo -n true", step_timeout=20.0 * step_scale)
    results.append(("live_sudo_nopasswd", rc == 0, f"sudo -n true rc={rc}"))

    # Check 2: UFW active with default deny incoming
    rc, out = harness.run_cmd("UFW", "sudo -n ufw status verbose", step_timeout=20.0 * step_scale)
    ufw_ok = (
        rc == 0
        and re.search(r"Status:\s+active", out, re.IGNORECASE) is not None
        and re.search(r"Default:\s+deny\s+\(incoming\)", out, re.IGNORECASE) is not None
    )
    results.append(("ufw_default_deny", ufw_ok, " ".join(out.splitlines()[:4])[:140]))

    # Check 3: ssh.service disabled and inactive
    rc_en, out_en = harness.run_cmd("SSH_EN", "systemctl is-enabled ssh.service || true", step_timeout=20.0 * step_scale)
    rc_act, out_act = harness.run_cmd("SSH_ACT", "systemctl is-active ssh.service || true", step_timeout=20.0 * step_scale)
    ssh_ok = ("disabled" in out_en) and ("inactive" in out_act)
    results.append(("ssh_disabled", ssh_ok, f"enabled={out_en.strip()!r}, active={out_act.strip()!r}"))

    # Check 4: root account locked
    rc, out = harness.run_cmd("ROOT_LOCK", "sudo -n passwd -S root", step_timeout=20.0 * step_scale)
    root_ok = rc == 0 and re.search(r"^root\s+L\b", out, re.MULTILINE) is not None
    results.append(("root_locked", root_ok, out.strip()))

    # Check 5: mahi-lang --set ur succeeds and persists ur + RTL env
    rc_set, out_set = harness.run_cmd("LANG_SET", "mahi-lang --set ur", step_timeout=25.0 * step_scale)
    rc_cur, out_cur = harness.run_cmd("LANG_CUR", "mahi-lang --current && grep GTK_TEXT_DIRECTION ~/.config/mahi/lang.env", step_timeout=20.0 * step_scale)
    lang_ok = (rc_set == 0) and (rc_cur == 0) and ("ur" in out_cur) and ('GTK_TEXT_DIRECTION="rtl"' in out_cur)
    results.append(("mahi_lang_ur", lang_ok, f"rc_set={rc_set}, state={out_cur.strip()!r}"))

    # Clean poweroff (best-effort)
    harness.send(b"sudo -n poweroff\n")
    time.sleep(1.0)
except Exception as exc:
    print(f"[smoke] ERROR: {exc}", file=sys.stderr)
finally:
    harness.close()
    shutil.rmtree(tmp_dir, ignore_errors=True)

print("\n=== ماہی Runtime ISO Smoke Test Summary ===")
all_ok = len(results) >= 7
for name, ok, detail in results:
    status = "PASS" if ok else "FAIL"
    print(f"  [{status}] {name:20s} : {detail}")
    if not ok:
        all_ok = False

if not all_ok:
    print("\n--- Last 40 lines of serial output ---")
    tail = "\n".join(harness.clean_buf.splitlines()[-40:])
    print(tail)
    sys.exit(1)

print("\n[PASS] All Mahi OS live ISO runtime assertions passed.")
sys.exit(0)
PYEOF
