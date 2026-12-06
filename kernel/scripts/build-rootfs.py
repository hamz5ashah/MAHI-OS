#!/usr/bin/env python3
"""Build a read-only POSIX `ustar` rootfs disk image containing static x86_64 ELF64 user binaries.

Used by Stage 5 of Mahi Kernel (`make -C kernel qemu` / `check`) so Ring 3 user programs
are loaded from a legacy-free VirtIO 1.x PCI block device (`disable-legacy=on`) rather than
embedded test blobs.

Generates standard POSIX.1-1988 `ustar` archive padded to 64 KiB (128 x 512-byte sectors) with:
  - bin/hello.elf        : sys_write(1, "[mahi-disk] ...", len) + sys_exit(0)
  - bin/null_deref.elf   : Ring 3 NULL dereference -> #PF kill without kernel crash
  - bin/bad_syscalls.elf : verifies kernel_ptr=-14, unmapped_user_ptr=-14, bad_fd=-9 -> sys_exit(0)
  - bin/preempt_a.elf    : CPU busy-loop + sys_write(1, "A", 1) x 6 + sys_exit(0)
  - bin/preempt_b.elf    : CPU busy-loop + sys_write(1, "B", 1) x 6 + sys_exit(0)
"""

from __future__ import annotations

import argparse
import io
import struct
import tarfile
from pathlib import Path

CODE_VA = 0x0000_0080_0040_0000
RODATA_VA = CODE_VA + 0x1000
SYS_WRITE = 1
SYS_EXIT = 60

PT_LOAD = 1
PF_X = 1
PF_W = 2
PF_R = 4


def encode_static_elf64(
    code_va: int,
    code_bytes: bytes,
    rodata_va: int = 0,
    rodata_bytes: bytes = b"",
) -> bytes:
    """Build a minimal strictly W^X static x86_64 ELF64 ET_EXEC binary."""
    ph_count = 2 if rodata_bytes else 1
    ehdr_size = 64
    phdr_size = 56
    code_off = ehdr_size + ph_count * phdr_size
    rodata_off = code_off + len(code_bytes)

    e_ident = bytearray(16)
    e_ident[0:4] = b"\x7fELF"
    e_ident[4] = 2  # ELFCLASS64
    e_ident[5] = 1  # ELFDATA2LSB
    e_ident[6] = 1  # EV_CURRENT

    ehdr = struct.pack(
        "<16sHHIQQQIHHHHHH",
        bytes(e_ident),
        2,          # ET_EXEC
        62,         # EM_X86_64
        1,          # EV_CURRENT
        code_va,    # e_entry
        ehdr_size,  # e_phoff
        0,          # e_shoff
        0,          # e_flags
        ehdr_size,  # e_ehsize
        phdr_size,  # e_phentsize
        ph_count,   # e_phnum
        0,          # e_shentsize
        0,          # e_shnum
        0,          # e_shstrndx
    )

    ph_code = struct.pack(
        "<IIQQQQQQ",
        PT_LOAD,
        PF_R | PF_X,
        code_off,
        code_va,
        code_va,
        len(code_bytes),
        len(code_bytes),
        0x1000,
    )

    parts = [ehdr, ph_code]
    if rodata_bytes:
        ph_rodata = struct.pack(
            "<IIQQQQQQ",
            PT_LOAD,
            PF_R,
            rodata_off,
            rodata_va,
            rodata_va,
            len(rodata_bytes),
            len(rodata_bytes),
            0x1000,
        )
        parts.append(ph_rodata)

    parts.append(code_bytes)
    if rodata_bytes:
        parts.append(rodata_bytes)
    return b"".join(parts)


def mov_eax(imm: int) -> bytes:
    return b"\xB8" + struct.pack("<I", imm)


def mov_edi(imm: int) -> bytes:
    return b"\xBF" + struct.pack("<I", imm)


def mov_rsi64(imm: int) -> bytes:
    return b"\x48\xBE" + struct.pack("<Q", imm)


def mov_edx(imm: int) -> bytes:
    return b"\xBA" + struct.pack("<I", imm)


def build_hello_elf() -> bytes:
    msg = b"[mahi-disk] Ring 3 ELF64 loaded from VirtIO-blk ustar!\n"
    code = bytearray()
    code += mov_eax(SYS_WRITE)
    code += mov_edi(1)
    code += mov_rsi64(RODATA_VA)
    code += mov_edx(len(msg))
    code += b"\x0F\x05"  # syscall
    # if rax == len(msg) exit(0) else exit(1)
    code += mov_edi(0)
    code += b"\x48\x3D" + struct.pack("<I", len(msg))
    code += b"\x74\x05"
    code += mov_edi(1)
    code += mov_eax(SYS_EXIT)
    code += b"\x0F\x05"
    code += b"\x0F\x0B"
    return encode_static_elf64(CODE_VA, bytes(code), RODATA_VA, msg)


def build_null_deref_elf() -> bytes:
    code = bytes([
        0x31, 0xC0,                   # xor eax, eax
        0x48, 0x8B, 0x00,             # mov rax, [rax] -> Ring 3 #PF CR2=0
        0xBF, 0x63, 0x00, 0x00, 0x00, # mov edi, 99
        0xB8, 0x3C, 0x00, 0x00, 0x00, # mov eax, 60
        0x0F, 0x05,                   # syscall
    ])
    return encode_static_elf64(CODE_VA, code)


def build_bad_syscalls_elf() -> bytes:
    code = bytearray()
    patches: list[int] = []

    # (a) kernel heap pointer -> -14 (-EFAULT)
    code += mov_eax(SYS_WRITE) + mov_edi(1) + mov_rsi64(0xFFFF_A000_0000_1000) + mov_edx(16) + b"\x0F\x05"
    code += b"\x48\x83\xF8" + struct.pack("<b", -14) + b"\x75\x00"
    patches.append(len(code) - 1)

    # (b) unmapped user-range pointer -> -14 (-EFAULT)
    code += mov_eax(SYS_WRITE) + mov_edi(1) + mov_rsi64(0x0000_0080_DEAD_0000) + mov_edx(16) + b"\x0F\x05"
    code += b"\x48\x83\xF8" + struct.pack("<b", -14) + b"\x75\x00"
    patches.append(len(code) - 1)

    # (c) invalid fd=99 -> -9 (-EBADF)
    code += mov_eax(SYS_WRITE) + mov_edi(99) + mov_rsi64(RODATA_VA) + mov_edx(4) + b"\x0F\x05"
    code += b"\x48\x83\xF8" + struct.pack("<b", -9) + b"\x75\x00"
    patches.append(len(code) - 1)

    code += mov_edi(0) + mov_eax(SYS_EXIT) + b"\x0F\x05"
    fail_off = len(code)
    code += mov_edi(1) + mov_eax(SYS_EXIT) + b"\x0F\x05"
    for idx in patches:
        code[idx] = fail_off - (idx + 1)

    return encode_static_elf64(CODE_VA, bytes(code), RODATA_VA, b"disk")


def build_preempt_worker_elf(tag: bytes, iterations: int = 6, spin_count: int = 400_000) -> bytes:
    """Emit a Ring 3 CPU-bound worker that never yields: burns `spin_count` iterations per step,
    then writes `tag` (1 byte) via `SYS_WRITE`, repeated `iterations` times, then `SYS_EXIT(0)`."""
    assert len(tag) == 1
    code = bytearray()
    # r12d = outer loop counter (callee-saved across SYSCALL!)
    code += b"\x41\xBC" + struct.pack("<I", iterations)  # mov r12d, iterations
    outer_start = len(code)

    # Inner busy-wait loop (triggers LAPIC timer preemption in Ring 3 without yielding):
    # mov r13d, spin_count; 1: pause; dec r13d; jnz 1b
    code += b"\x41\xBD" + struct.pack("<I", spin_count)  # mov r13d, spin_count
    inner_start = len(code)
    code += b"\xF3\x90"        # pause
    code += b"\x41\xFF\xCD"    # dec r13d
    rel_inner = inner_start - (len(code) + 2)
    code += b"\x75" + struct.pack("<b", rel_inner)  # jnz inner_start

    # sys_write(1, RODATA_VA, 1)
    code += mov_eax(SYS_WRITE)
    code += mov_edi(1)
    code += mov_rsi64(RODATA_VA)
    code += mov_edx(1)
    code += b"\x0F\x05"  # syscall

    # dec r12d; jnz outer_start
    code += b"\x41\xFF\xCC"  # dec r12d
    rel_outer = outer_start - (len(code) + 2)
    code += b"\x75" + struct.pack("<b", rel_outer)  # jnz outer_start

    # sys_exit(0)
    code += mov_edi(0)
    code += mov_eax(SYS_EXIT)
    code += b"\x0F\x05"
    code += b"\x0F\x0B"
    return encode_static_elf64(CODE_VA, bytes(code), RODATA_VA, tag)


def main() -> int:
    parser = argparse.ArgumentParser(description="Build Mahi Kernel Stage 5 ustar rootfs image")
    parser.add_argument("--out", required=True, help="Output raw rootfs image path")
    parser.add_argument("--size-kib", type=int, default=64, help="Padded image size in KiB (default: 64)")
    args = parser.parse_args()

    entries = [
        ("bin/hello.elf", build_hello_elf()),
        ("bin/null_deref.elf", build_null_deref_elf()),
        ("bin/bad_syscalls.elf", build_bad_syscalls_elf()),
        ("bin/preempt_a.elf", build_preempt_worker_elf(b"A")),
        ("bin/preempt_b.elf", build_preempt_worker_elf(b"B")),
    ]

    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as tf:
        for name, data in entries:
            info = tarfile.TarInfo(name=name)
            info.size = len(data)
            info.mode = 0o755
            info.uid = 0
            info.gid = 0
            info.uname = "root"
            info.gname = "root"
            info.mtime = 0
            tf.addfile(info, io.BytesIO(data))

    raw = buf.getvalue()
    target_bytes = args.size_kib * 1024
    if len(raw) > target_bytes:
        raise SystemExit(f"ustar rootfs ({len(raw)} bytes) exceeds target {target_bytes} bytes")
    padded = raw + b"\x00" * (target_bytes - len(raw))

    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(padded)
    print(f"[rootfs] Built {out_path} ({len(padded)} bytes, {len(entries)} static ELF64 binaries in POSIX ustar)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
