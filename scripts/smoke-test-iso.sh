#!/usr/bin/env bash
# ==============================================================================
# ماہی (mahi.iso) — Headless QEMU Runtime ISO Smoke Test (CI-Ready)
#
# Boots mahi.iso headless under QEMU (--cli serial console, COM1 115200 8N1),
# selects "ماہی Live (Pure CLI / Headless)" in GRUB, logs into the live session
# as mahi/mahi, and runs ALL runtime assertions (never short-circuiting after
# login):
#   1. Live boot reaches serial login prompt (`mahi login:`)
#   2. Authenticated shell login as `mahi` (`id -un` == `mahi`)
#   3. `sudo -n true` works passwordless for `mahi` in the live session
#   4. `ufw status verbose` is active with `Default: deny (incoming)`
#   5. `ssh.service` is disabled and inactive
#   6. `passwd -S root` reports `root L` (root account locked)
#   7. `50-mahi-hardening.conf` enforces root/password/kbd-interactive auth off
#   8. Calamares `install-debian.desktop` + `removeuser.conf` + `settings.conf`
#   9. Plymouth default theme `mahi-boot` + descriptor + frames present
#  10. LightDM `user-session=xfce` + live `autologin-user=mahi` configured
#  11. `mahi-lang --set ur` succeeds (`mahi-lang --current` == `ur`, RTL env set)
#
# Echo-safe marker wrapping, computed guest-side token evaluation, failure
# diagnostics, and JSON summary output live in scripts/smoke_harness.py.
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
SUMMARY_PATH=""

usage() {
    cat <<'EOF'
Usage: bash ./scripts/smoke-test-iso.sh [OPTIONS]

Options:
  --iso <path>       Path to mahi.iso (default: ./mahi.iso)
  --timeout <sec>    Overall boot + assertion timeout in seconds (default: 240)
  --ram <MB>         Guest RAM in MB (default: 2048)
  --cpus <N>         Guest vCPU count (default: 2)
  --uefi             Boot via OVMF UEFI firmware instead of SeaBIOS
  --log <path>       Save full raw serial console transcript to file
  --summary <path>   Write machine-readable JSON summary of all checks to file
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
        --summary) SUMMARY_PATH="$2"; shift 2 ;;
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
    echo "       Build it first on a Debian 12/13 host with: sudo bash ./build.sh" >&2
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

exec python3 - "${PROJECT_ROOT}" "${ISO_PATH}" "${TIMEOUT_SEC}" "${RAM_MB}" "${CPUS}" "${OVMF_CODE}" "${LOG_PATH}" "${SUMMARY_PATH}" <<'PYEOF'
import os
import pty
import re
import select
import shutil
import subprocess
import sys
import tempfile
import time

project_root = sys.argv[1]
iso_path = sys.argv[2]
timeout_sec = int(sys.argv[3])
ram_mb = sys.argv[4]
cpus = sys.argv[5]
ovmf_code = sys.argv[6]
log_path = sys.argv[7]
summary_path = sys.argv[8]

sys.path.insert(0, os.path.join(project_root, "scripts"))
import smoke_harness as sh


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
        self.clean_buf += sh.strip_ansi(text)
        if self.log_fh:
            self.log_fh.write(text)
            self.log_fh.flush()
        return True

    def send(self, data: bytes) -> None:
        os.write(self.master_fd, data)

    def wait_for(self, pattern: str | re.Pattern[str], step_timeout: float, start_pos: int = 0) -> re.Match | None:
        regex = re.compile(pattern, re.MULTILINE) if isinstance(pattern, str) else pattern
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
        pos = len(self.clean_buf)
        wrapped = sh.build_wrapped_cmd(tag, cmd)
        self.send(wrapped.encode("utf-8"))
        end_re = sh.end_regex_for(tag)
        m = self.wait_for(end_re, step_timeout, start_pos=pos)
        if not m:
            return -1, self.clean_buf[pos:]
        parsed = sh.extract_cmd_output(self.clean_buf[pos : m.end()], tag)
        if parsed is None:
            return -1, self.clean_buf[pos : m.end()]
        return parsed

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
accelerator = "kvm" if kvm_enabled else "tcg"
if kvm_enabled:
    qemu_cmd.extend(["-enable-kvm", "-cpu", "host"])
    print("[smoke] Acceleration: KVM (-cpu host)")
else:
    qemu_cmd.extend(["-cpu", "max"])
    print("[smoke] Acceleration: TCG software emulation (-cpu max; slower boot)")

step_scale = 1.0 if kvm_enabled else 2.5
firmware = "uefi" if ovmf_code else "bios"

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
results: list[sh.CheckResult] = []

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
        results.append(sh.CheckResult("live_boot_login", False, "Timed out waiting for 'mahi login:' on serial"))
        raise RuntimeError("Live boot did not reach login prompt")
    results.append(sh.CheckResult("live_boot_login", True, "Reached 'mahi login:' on serial console"))

    # Step 3: Authenticate as mahi / mahi
    harness.send(b"mahi\n")
    pw_match = harness.wait_for(r"Password:", step_timeout=20.0 * step_scale, start_pos=login_match.end())
    if not pw_match:
        results.append(sh.CheckResult("mahi_auth", False, "Did not receive Password: prompt"))
        raise RuntimeError("Login failed before password prompt")
    harness.send(b"mahi\n")

    # Wait for zsh initialization (compinit + neofetch banner) to reach prompt before running commands
    harness.wait_for(r"└─\$|mahi@mahi|\$\s*$", step_timeout=25.0 * step_scale, start_pos=pw_match.end())
    rc_auth, out_auth = harness.run_cmd(
        sh.AUTH_CHECK_SPEC.tag,
        sh.AUTH_CHECK_SPEC.cmd,
        step_timeout=sh.AUTH_CHECK_SPEC.step_timeout * step_scale,
    )
    auth_res = sh.evaluate_token_check(sh.AUTH_CHECK_SPEC, rc_auth, out_auth)
    results.append(auth_res)
    if not auth_res.passed:
        raise RuntimeError("Authenticated shell check failed")

    # Extract user/home context from auth output for failure diagnostics on subsequent checks
    ctx_match = re.search(r"user=\S+\s+home=\S+", out_auth)
    ctx_info = ctx_match.group(0) if ctx_match else ""

    # Step 4: Run ALL post-login checks without short-circuiting on failure
    results.extend(
        sh.run_post_login_checks(
            runner=harness.run_cmd,
            step_scale=step_scale,
            context_info=ctx_info,
        )
    )

    # Clean poweroff (best-effort)
    harness.send(b"sudo -n poweroff\n")
    time.sleep(1.0)
except Exception as exc:
    print(f"[smoke] ERROR: {exc}", file=sys.stderr)
finally:
    harness.close()
    shutil.rmtree(tmp_dir, ignore_errors=True)

summary_payload = sh.build_summary_payload(
    iso_path=iso_path,
    firmware=firmware,
    accelerator=accelerator,
    results=results,
)
if summary_path:
    sh.write_summary_json(summary_path, summary_payload)
    print(f"[smoke] Wrote JSON summary: {summary_path}")

print("\n=== ماہی Runtime ISO Smoke Test Summary ===")
for item in results:
    status = "PASS" if item.passed else "FAIL"
    print(f"  [{status}] {item.name:24s} : {item.detail}")

if not summary_payload["overall_passed"]:
    print("\n--- Last 40 lines of serial output ---")
    tail = "\n".join(harness.clean_buf.splitlines()[-40:])
    print(tail)
    sys.exit(1)

print(
    f"\n[PASS] All {summary_payload['passed_count']}/{summary_payload['total_count']} "
    "Mahi OS live ISO runtime assertions passed."
)
sys.exit(0)
PYEOF
