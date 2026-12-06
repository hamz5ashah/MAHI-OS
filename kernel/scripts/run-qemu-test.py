#!/usr/bin/env python3
"""Automated QEMU/OVMF serial verification harness for Mahi Kernel (Stages 1 & 2).

Boots the compiled UEFI kernel in QEMU with OVMF firmware and `isa-debug-exit`,
captures COM1 serial output, and exits 0 only if:
  1. QEMU exits cleanly with `isa-debug-exit` success status 33 ((0x10 << 1) | 1).
  2. Required Stage 1 + Stage 2 serial markers appear, including "Mahi kernel up".
  3. No kernel panic or fatal CPU exception markers appear.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

EXPECTED_EXIT_CODE = 33  # (0x10 << 1) | 1 from isa-debug-exit

REQUIRED_MARKERS = [
    "[mahi] Stage 1 boot starting",
    "[mahi] UEFI exited cleanly",
    "[mahi] Memory map:",
    "[mahi] Loaded Mahi GDT",
    "[mahi] IDT self-test passed",
    "[mahi] CPU security:",
    "[mahi] Stage 2 frame allocator:",
    "[mahi] Stage 2 paging: loaded Mahi CR3=",
    "[mahi] Stage 2 guard/W^X hardware #PF selftest passed",
    "[mahi] Stage 2 kernel heap verified",
    "[mahi] Stage 3 guarded stack active",
    "[mahi] Stage 3 ACPI: RSDP rev=",
    "[mahi] Stage 3 APIC: 8259 PIC disabled, LAPIC enabled",
    "[mahi] Stage 3 timer: PIT-calibrated LAPIC periodic IRQ verified",
    "[mahi] Stage 3 cooperative threads verified",
    "[mahi] Stage 3 preemptive round-robin verified",
    "[mahi] Stage 4 SYSCALL/SYSRET active",
    "[mahi] Stage 4 SMAP violation caught",
    "[mahi-user] Hello from Ring 3 via SYSCALL!",
    "[mahi] Stage 4 Ring 3 sys_write+sys_exit verified",
    "[mahi] Stage 4 Ring 3 null-deref killed without crashing kernel",
    "[mahi] Stage 4 bad-pointer syscalls rejected with error codes",
    "[mahi] Stage 5 VirtIO-blk+ustar rootfs mounted",
    "[mahi-disk] Ring 3 ELF64 loaded from VirtIO-blk ustar!",
    "[mahi] Stage 5 frame reclamation verified (cycles=8,",
    "[mahi] Stage 5 Ring 3 preemptive scheduling verified",
    "Mahi kernel up",
]

FORBIDDEN_MARKERS = [
    "KERNEL PANIC",
    "FATAL CPU EXCEPTION",
    "[mahi] ERROR:",
]

OVMF_CODE_CANDIDATES = [
    "/usr/share/OVMF/OVMF_CODE_4M.fd",
    "/usr/share/OVMF/OVMF_CODE.fd",
    "/usr/share/edk2/ovmf/OVMF_CODE.fd",
    "/usr/share/ovmf/OVMF.fd",
]

OVMF_VARS_CANDIDATES = [
    "/usr/share/OVMF/OVMF_VARS_4M.fd",
    "/usr/share/OVMF/OVMF_VARS.fd",
    "/usr/share/edk2/ovmf/OVMF_VARS.fd",
]


def find_first_existing(candidates: list[str]) -> Path | None:
    for path_str in candidates:
        p = Path(path_str)
        if p.is_file():
            return p
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description="Run Mahi Kernel Stage 1 QEMU/OVMF test")
    parser.add_argument("--esp-img", required=True, help="Path to FAT32 EFI System Partition image")
    parser.add_argument("--esp-dir", required=True, help="Fallback ESP directory for QEMU VVFAT")
    parser.add_argument("--rootfs-img", required=True, help="Path to Stage 5 read-only ustar VirtIO-blk image")
    parser.add_argument("--build-dir", required=True, help="Working directory for writable OVMF VARS copy")
    parser.add_argument("--timeout", type=int, default=30, help="QEMU execution timeout in seconds")
    args = parser.parse_args()

    if shutil.which("qemu-system-x86_64") is None:
        print("[FAIL] qemu-system-x86_64 not found on PATH.", file=sys.stderr)
        return 2

    ovmf_code = find_first_existing(OVMF_CODE_CANDIDATES)
    if ovmf_code is None:
        print("[FAIL] OVMF firmware not found. Install the 'ovmf' package.", file=sys.stderr)
        return 2

    build_dir = Path(args.build_dir)
    build_dir.mkdir(parents=True, exist_ok=True)
    serial_log = build_dir / "qemu-serial.log"

    cmd = [
        "qemu-system-x86_64",
        "-machine", "q35",
        "-cpu", "max",
        "-m", "256M",
        "-nographic",
        "-no-reboot",
        "-serial", "stdio",
        "-monitor", "none",
        "-device", "isa-debug-exit,iobase=0xf4,iosize=0x04",
        "-drive", f"if=pflash,format=raw,readonly=on,file={ovmf_code}",
    ]

    # Pair OVMF_CODE_4M.fd with a matching writable copy of OVMF_VARS_4M.fd when available.
    ovmf_vars_src = find_first_existing(OVMF_VARS_CANDIDATES)
    if ovmf_vars_src is not None and "OVMF_CODE" in ovmf_code.name:
        vars_copy = build_dir / "OVMF_VARS.fd"
        shutil.copyfile(ovmf_vars_src, vars_copy)
        cmd += ["-drive", f"if=pflash,format=raw,file={vars_copy}"]

    esp_img = Path(args.esp_img)
    if esp_img.is_file():
        cmd += ["-drive", f"if=virtio,format=raw,file={esp_img}"]
    else:
        cmd += ["-drive", f"format=raw,file=fat:ro:{args.esp_dir}"]

    rootfs_img = Path(args.rootfs_img)
    if not rootfs_img.is_file():
        print(f"[FAIL] Stage 5 rootfs image not found: {rootfs_img}", file=sys.stderr)
        return 2
    # Legacy-free modern VirtIO 1.x PCI block device (0x1AF4:0x1042, read-only)
    cmd += [
        "-drive", f"id=mahi_rootfs,if=none,format=raw,readonly=on,file={rootfs_img}",
        "-device", "virtio-blk-pci,drive=mahi_rootfs,disable-legacy=on,disable-modern=off",
    ]

    print(f"[qemu-test] Launching: {' '.join(cmd)}")
    try:
        proc = subprocess.run(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=args.timeout,
            check=False,
        )
    except subprocess.TimeoutExpired as exc:
        output = (exc.stdout or b"").decode("utf-8", errors="replace")
        serial_log.write_text(output, encoding="utf-8")
        print(output)
        print(f"[FAIL] QEMU timed out after {args.timeout}s without clean halt.", file=sys.stderr)
        return 1

    output = proc.stdout.decode("utf-8", errors="replace")
    serial_log.write_text(output, encoding="utf-8")
    print("--- QEMU SERIAL OUTPUT BEGIN ---")
    print(output.rstrip())
    print("--- QEMU SERIAL OUTPUT END ---")

    failures: list[str] = []
    if proc.returncode != EXPECTED_EXIT_CODE:
        failures.append(
            f"unexpected QEMU exit code {proc.returncode} (expected {EXPECTED_EXIT_CODE} from isa-debug-exit 0x10)"
        )

    for marker in REQUIRED_MARKERS:
        if marker not in output:
            failures.append(f"missing required serial marker: {marker!r}")

    for bad in FORBIDDEN_MARKERS:
        if bad in output:
            failures.append(f"detected forbidden serial marker: {bad!r}")

    if failures:
        for msg in failures:
            print(f"[FAIL] {msg}", file=sys.stderr)
        return 1

    print(f"[PASS] Mahi Kernel Stages 1-5 verified in QEMU/OVMF (exit={proc.returncode}, all {len(REQUIRED_MARKERS)} markers matched).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
