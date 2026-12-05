# Stage 1 Design Note: UEFI Boot, Memory Map, GDT/TSS/IDT, Serial, and Clean Halt

## 1. Scope & Goal
Stage 1 establishes the minimal, verifiable x86_64 bare-metal foundation for Mahi Kernel under `kernel/`, completely isolated from the existing Debian 12 live-build Mahi OS project.

**Acceptance gate:** `make -C kernel qemu` compiles the `no_std` Rust kernel for `x86_64-unknown-uefi`, boots it under QEMU/OVMF, captures the UEFI memory map and exits Boot Services, switches onto Mahi's own GDT/TSS/IDT, verifies exception dispatch via a live `int3` (`#BP`) round-trip, enables supported CPU hardening (`CR0.WP`, `IA32_EFER.NXE`, `CR4.SMEP`, `CR4.SMAP`), prints `Mahi kernel up` on COM1 serial, and exits cleanly with a machine-checkable pass/fail code.

---

## 2. Crate Architecture & `unsafe` Containment
The workspace (`kernel/Cargo.toml`) is split into two crates with zero external crates.io dependencies:

1. **`mahi-arch` (`#![cfg_attr(not(test), no_std)]`, `#![forbid(unsafe_code)]`)**
   Pure, host-testable data structures and bit-level encoders:
   - `uefi_abi.rs`: Verified `#[repr(C)]` UEFI 2.10 tables (`TableHeader`, `SystemTable`, `BootServices`, `MemoryDescriptor`) and a bounds-checked `MemoryMapIter` / `summarize_memory_map` parser that steps strictly by runtime `descriptor_size`.
   - `gdt.rs`: 64-bit GDT descriptor encoders, `Tss64` (104 bytes, packed per Figure 8-11), and 16-byte 64-bit TSS descriptor encoding. Selector layout places `USER_DATA` (`0x1B`) before `USER_CODE` (`0x23`) to align directly with `STAR`/`SYSRET` in Stage 4.
   - `idt.rs`: 16-byte 64-bit IDT gate descriptor builder (`IdtEntry`, 256-entry `IdtTable`) and architectural exception metadata (`0..=31`).
   - `serial_regs.rs`: PC16550D register offsets, bitmasks, and checked baud-rate divisor math.
   - `security.rs`: CPUID feature decoding (`NX`, `SMEP`, `SMAP`) and `CR0`/`CR4`/`IA32_EFER` hardening planner.

2. **`mahi-kernel` (`#![no_std]`, `#![no_main]`, target `x86_64-unknown-uefi`)**
   All `unsafe` code is confined to five small, documented modules:
   - `arch/io.rs`: `inb`, `outb`, `outl` port I/O wrappers.
   - `arch/serial.rs`: Polled PC16550D COM1 (`0x3F8`, 115200 8N1) driver with loopback self-test and bounded TX spin guards.
   - `arch/cpu.rs`: `lgdt` + far `retfq` CS reload + `ltr`, `lidt`, `cli`/`hlt`, `cpuid`, `CR0`/`CR2`/`CR4`/`MSR` helpers, and `int3` self-test trigger.
   - `arch/interrupts.rs`: Static GDT, 64-bit TSS with dedicated 16 KiB 16-byte-aligned IST1 Double Fault (`#DF`) stack, 256-entry IDT, and minimal `global_asm!` stubs for vectors `0..=31` + default catch-all.
   - `boot/uefi.rs`: UEFI table signature validation (`IBI SYST`, `BOOTSERV`), watchdog disable (`SetWatchdogTimer(0, ...)`), static 64 KiB memory map capture, and `ExitBootServices` retry loop.
   - `arch/qemu_exit.rs`: Flushes UART and writes `0x10` (success -> host exit `33`) or `0x11` (failure -> host exit `35`) to QEMU `isa-debug-exit` (`0xF4`), falling back to `cli; loop { hlt }` on real hardware.

---

## 3. Architectural Decisions & Security Foundation
- **Direct UEFI PE32+ image (`x86_64-unknown-uefi`) without third-party crates:** Eliminates supply-chain drift and keeps builds reproducible offline while compiling directly to `EFI/BOOT/BOOTX64.EFI`. Stage 2 will transition from OVMF's identity page tables to Mahi's own 4-level higher-half page tables with W^X enforcement and guard pages.
- **Static 64 KiB memory map buffer:** Calling `AllocatePool` between `GetMemoryMap` and `ExitBootServices` mutates the memory map and invalidates `map_key`. Using a static buffer avoids allocator calls during the handoff window while still honoring UEFI 2.10 Section 7.4.6's retry requirement.
- **Dedicated IST1 stack for Double Fault (`#DF`, vector 8):** Prevents stack overflow faults from cascading into triple faults.
- **Early CPU hardening (`CR0.WP`, `EFER.NXE`, `CR4.SMEP`, `CR4.SMAP`):** Queried via `CPUID` before writing control registers so unsupported hardware never `#GP`s, establishing hardware enforcement against Ring 0 writes to RO pages and execution/access of user pages from Stage 1 onward.
- **Uniform 16-byte stack alignment in `mahi_common_isr_stub`:** Hardware aligns `RSP` to 16 bytes before pushing 40 bytes (`SS..RIP`); stubs normalize error code (8B) + vector (8B) + 15 GPRs (120B) = 176 bytes (`176 % 16 == 0`) before calling `extern "sysv64" fn mahi_exception_dispatch(&mut ExceptionFrame)`.

---

## 4. Primary Specifications Cited
- **UEFI Specification Version 2.10** (cross-checked against TianoCore EDK II `MdePkg/Include/Uefi/UefiSpec.h`):
  - Section 2.3.4 (x64 calling convention and initial state)
  - Section 4.1 (`EFI_IMAGE_ENTRY_POINT`), 4.2 (`EFI_TABLE_HEADER`), 4.3 (`EFI_SYSTEM_TABLE`), 4.4.1 (`EFI_BOOT_SERVICES`)
  - Section 7.2 (`EFI_MEMORY_DESCRIPTOR`, `EFI_MEMORY_TYPE`, `GetMemoryMap`), Section 7.4.6 (`ExitBootServices`), Section 7.5 (`SetWatchdogTimer`), Appendix D (`EFI_STATUS`)
- **Intel® 64 and IA-32 Architectures Software Developer's Manual (SDM)**:
  - Vol. 2A `CPUID` (Leaf 07h/0 EBX bits 7 & 20; Leaf 8000_0001h EDX bit 20), `IN`/`OUT`, `LGDT`/`LIDT`/`LTR`, `RDMSR`/`WRMSR`
  - Vol. 3A Section 2.5 (`CR0.WP`, `CR4.SMEP`, `CR4.SMAP`), Section 3.4.2 & 3.4.5 (64-bit GDT descriptors), Section 3.5.1 (GDTR), Section 6.14.1–6.14.5 & Table 6-1 (64-bit IDT gates, error-code vectors, stack alignment, IST), Section 7.2.3 & Section 8.7 Figure 8-11 (64-bit TSS descriptor and 104-byte TSS layout)
  - Vol. 4 Table 2-2 (`IA32_EFER` MSR `0xC000_0080`, bit 11 `NXE`)
- **National Semiconductor / TI PC16550D Datasheet (SNLS378B)**:
  - Section 8, Table 1 (COM1 `0x3F8` register offsets, DLAB divisor latch, FCR, LCR, MCR loopback self-test, LSR `THRE`/`TEMT`)
- **QEMU `hw/misc/debugexit.c`**:
  - `isa-debug-exit` port `0xF4` exit code formula `(val << 1) | 1`

---

## 5. Next Stage (Stage 2: Memory Management) — First Three Concrete Tasks
1. **Build a pure, host-tested physical frame allocator (`mahi-arch` bitmap/region allocator)** fed directly from the retained UEFI memory map (reclaiming `EfiConventionalMemory` and post-exit `EfiBootServices{Code,Data}` while preserving loaded kernel, stack, runtime, and ACPI regions).
2. **Implement 4-level x86_64 page tables (PML4 -> PDPT -> PD -> PT)** enforcing strict W^X (`PRESENT | WRITABLE | NX` for data/stacks, `PRESENT` read-only executable for `.text`), kernel stack guard pages, and switching `CR3` off OVMF's identity maps onto our own higher-half + direct physical mapping.
3. **Add a kernel heap (`#[global_allocator]` with unit-tested slab/linked-list allocator) and Stage 2 QEMU acceptance tests** exercising an allocator stress test plus a controlled deliberate page fault caught and decoded by our `#PF` (vector 14) handler instead of triple-faulting.
