# Mahi Kernel — Stage 4 Design Note: Ring 3 User Mode, SYSCALL/SYSRET, ELF64, SMAP & Unsafe Audit

## Scope & Acceptance Gate
Stage 4 introduces hardware-enforced Ring 3 privilege separation, per-process address spaces, a static ELF64 loader, fast `SYSCALL`/`SYSRET` system calls, and audited SMAP-safe user memory copies:
1. **Ring 3 GDT & per-thread `TSS.RSP0` (`mahi-arch/src/gdt.rs`, `mahi-kernel/src/arch/interrupts.rs`):** User Data (`0x1B`), User Code (`0x23`), and per-process 16 KiB guarded Ring-0 kernel stacks installed in `TSS.RSP0` before every Ring 3 entry.
2. **Fast `SYSCALL`/`SYSRET` via `IA32_EFER.SCE`, `IA32_STAR`, `IA32_LSTAR`, `IA32_FMASK`, and `SWAPGS` (`mahi-arch/src/syscall.rs`, `mahi-kernel/src/user/mod.rs`):** Atomic switch onto the per-process `RSP0` via `IA32_KERNEL_GS_BASE`, canonical user `RIP` validation (CVE-2012-0217 mitigation), and `RFLAGS` sanitization (`IF=1`, `IOPL=0`, `AC=0`, `TF=0`).
3. **Per-process 4-level address space (`CR3`) with shared supervisor-only kernel mappings (`mahi-arch/src/paging.rs`, `mahi-kernel/src/mm/mod.rs`):** Fresh per-process `PML4` sharing `PML4[0]` (supervisor-only `U/S=0` kernel PE + identity map + MMIO) and `PML4[256..512]` (supervisor-only higher-half stacks & heap), with private user pages mapped strictly inside `PML4[1..256]` (`0x0000_0080_0000_0000..0x0000_7FFF_FFFF_0000`) using `UserCode` (`RX`, `U/S=1`), `UserRoData` (`RO+NX`, `U/S=1`), and `UserData` (`RW+NX`, `U/S=1`).
4. **SMEP & SMAP kept continuously enabled; audited `copy_from_user`/`copy_to_user`:** User pointers are validated against `[USER_SPACE_MIN, USER_SPACE_MAX)` in `#![forbid(unsafe_code)]` `mahi-arch`, then accessed via single-instruction `STAC` -> `MOV` -> `CLAC` stubs paired with hardware `#PF` exception-table recovery (`try_recover_uaccess_fault`) that immediately re-arms `CLAC` and returns `-EFAULT` (`-14`).
5. **Minimal static ELF64 (`ET_EXEC`, `EM_X86_64`) parser & loader (`mahi-arch/src/elf.rs`, `mahi-kernel/src/mm/mod.rs`):** Rejects RWX segments (`WxSegmentViolation`), overlapping page ranges (`OverlappingSegments`), out-of-range/kernel segments (`SegmentOutOfUserRange`), non-`ET_EXEC` images, and entry points outside executable segments. Zero-fills every user frame before copying segment bytes so no stale kernel RAM leaks to Ring 3.
6. **Minimal syscalls (`sys_write(fd=1|2)` to COM1 serial and `sys_exit(code)`):** Strict argument validation returning negative errnos (`-EBADF = -9`, `-EFAULT = -14`, `-EINVAL = -22`, `-ENOSYS = -38`) instead of panicking.
7. **Live QEMU/OVMF verification (`make -C kernel check`, 23 serial markers, `exit=33`):**
   - Hardware SMAP violation caught on direct Ring 0 read of a mapped `U/S=1` user page (`P=true, W=false, U/S=false`) while `copy_from_user` succeeds on the same address.
   - Ring 3 ELF64 Program #1 prints `[mahi-user] Hello from Ring 3 via SYSCALL!` via `sys_write` and exits `0` on its own `CR3`.
   - Ring 3 ELF64 Program #2 triggers a NULL dereference `#PF` (`CR2=0x0, U/S=true`) and is killed cleanly without crashing the kernel.
   - Ring 3 ELF64 Program #3 passes a kernel heap pointer (`0xFFFF_A000_0000_1000`), an unmapped pointer inside user range (`0x0000_0080_DEAD_0000`), and an invalid fd (`99`) to `sys_write`, receiving exact error codes (`-14`, `-14`, `-9`) and exiting `0`.

## Primary Specifications Cited
- **Intel® 64 and IA-32 Architectures Software Developer's Manual (SDM):**
  - **Vol. 2B — `SYSCALL` & `SYSRET` Instruction Reference:**
    - `IA32_STAR[47:32]` -> `SYSCALL` loads `CS = STAR[47:32] & 0xFFFC` (`0x08`), `SS = (STAR[47:32] + 8) & 0xFFFC` (`0x10`).
    - `IA32_STAR[63:48]` -> 64-bit `SYSRET` loads `SS = (STAR[63:48] + 8) | 3` (`0x1B`), `CS = (STAR[63:48] + 16) | 3` (`0x23`).
    - `SYSCALL` saves `RIP -> RCX`, `RFLAGS -> R11`, masks `RFLAGS &= ~IA32_FMASK`, jumps to `IA32_LSTAR`.
    - Canonical address check on `RCX` prior to `SYSRETQ` (prevents Ring 0 `#GP` with user `RSP`, CVE-2012-0217).
  - **Vol. 2B — `SWAPGS`, `STAC`, `CLAC` Instruction Reference:**
    - `SWAPGS` exchanges `IA32_GS_BASE` (`0xC000_0101`) and `IA32_KERNEL_GS_BASE` (`0xC000_0102`) in Ring 0 without clobbering any GPR.
    - `STAC`/`CLAC` set/clear `RFLAGS.AC` (bit 18) for tightly scoped Ring 0 user-memory access under `CR4.SMAP = 1`.
  - **Vol. 3A §2.5 (Control Registers) & §4.6 (Access Rights — SMEP & SMAP):**
    - `CR4.SMEP` (bit 20): Ring 0 instruction fetch from any `U/S=1` page raises `#PF`.
    - `CR4.SMAP` (bit 21): Ring 0 explicit data access to any `U/S=1` page raises `#PF` (`P=1, U/S=0`) unless `RFLAGS.AC = 1`.
    - `IA32_FMASK` MUST include `AC` (bit 18) so Ring 3 cannot enter `SYSCALL` with `AC=1` to bypass SMAP.
  - **Vol. 3A §5.8.8 (Fast System Calls in 64-Bit Mode):** `IA32_EFER.SCE` (bit 0) enablement and `SWAPGS` kernel stack switching.
  - **Vol. 3A §8.7 (Task Management in 64-Bit Mode, Figure 8-11):** 64-bit TSS `RSP0` at offset `+0x04` loaded automatically by hardware on CPL 3 -> CPL 0 interrupts/exceptions.
  - **Vol. 4 Table 2-2:** Architectural MSR addresses (`0xC000_0080`, `0xC000_0081`, `0xC000_0082`, `0xC000_0084`, `0xC000_0101`, `0xC000_0102`).
- **ELF-64 Object File Format, Version 1.5 Draft 2 & System V ABI AMD64 Processor Supplement:**
  - Section 2 (`Elf64_Ehdr`: `e_ident`, `ELFCLASS64 = 2`, `ELFDATA2LSB = 1`, `ET_EXEC = 2`, `EM_X86_64 = 62`, `e_entry`, `e_phoff`, `e_phentsize = 56`, `e_phnum`).
  - Section 6 (`Elf64_Phdr`: `PT_LOAD = 1`, `PF_X = 1`, `PF_W = 2`, `PF_R = 4`, `p_offset`, `p_vaddr`, `p_filesz`, `p_memsz`).

## `SWAPGS` Invariant & Stack Discipline
- Whenever execution is outside `mahi_syscall_entry` (both in Ring 3 and in Ring 0 kernel/exception code):
  - `IA32_GS_BASE = 0`
  - `IA32_KERNEL_GS_BASE = &PER_CPU_SYSCALL`
- On `SYSCALL` entry from Ring 3:
  1. Hardware atomically clears `TF | IF | DF | NT | AC` via `IA32_FMASK = 0x0004_4700`.
  2. `mahi_syscall_entry` executes `swapgs`, saves user `RSP` to `gs:[8]`, loads `kernel_rsp0` (`gs:[0]`), pushes 16 qwords (128 bytes -> `RSP % 16 == 0` before `call`), and invokes `mahi_syscall_dispatch`.
  3. On normal return (`sys_write`, unknown syscall): pops all 16 qwords (including user `RSP`), executes `swapgs`, and returns via `sysretq` (after validating canonical `RCX` and sanitizing `R11`).
  4. On `sys_exit`: explicitly restores `IA32_GS_BASE = 0`, `IA32_KERNEL_GS_BASE = &PER_CPU_SYSCALL`, and kernel `CR3` before returning to the kernel runner.
- On hardware exception/IRQ from Ring 3 (e.g. `#PF` null deref):
  - Hardware switches `RSP` directly to `TSS.RSP0` without touching `GS_BASE`, so `IA32_GS_BASE` remains `0` and `IA32_KERNEL_GS_BASE` remains `&PER_CPU_SYSCALL`.

---

## Unsafe-Code Audit of Kernel Stages 1–3 (Findings & Fixes)

Every `unsafe` block, `unsafe fn`, and `unsafe impl` across `kernel/mahi-kernel/src/` (Stages 1–3) was audited for:
(a) explicit `# Safety` / `// SAFETY:` documentation,
(b) static mutability / `&mut` aliasing soundness,
(c) interrupt-safety of spinlocks and critical sections,
(d) x86_64 SysV64 ABI stack alignment in context-switch paths, and
(e) LAPIC EOI ordering in the timer ISR.

### High-Impact Findings & Fixes Applied
1. **Unsound `options(nomem)` on `sched::yield_now()` (`kernel/mahi-kernel/src/sched/mod.rs:135` — FIXED):**
   - `asm!("int 0x81", options(nomem, preserves_flags))` falsely promised LLVM that `int 0x81` neither reads nor writes memory. Because `int 0x81` context-switches to other threads that mutate shared memory before returning, `nomem` permitted compiler hoisting/sinking across thread yields.
   - **Fix:** Removed `nomem` (`asm!("int 0x81", options(preserves_flags))`) so the compiler treats `yield_now()` as a full memory barrier.
2. **Missing runtime serialization on static `UnsafeCell` globals `FRAME_ALLOCATOR` (`mm/mod.rs`) and `SCHEDULER` (`sched/mod.rs`) — FIXED:**
   - Previously relied solely on single-core `IF=0` discipline without an atomic lock guard; accidental re-entry from an exception/panic path would create aliasing `&mut` references (UB).
   - **Fix:** Wrapped all accesses in `with_frame_allocator` (`FRAME_LOCK: AtomicBool`) and `with_scheduler` (`SCHED_LOCK: AtomicBool`) inside `cpu::without_interrupts`, matching `GLOBAL_HEAP`'s IRQ-safe spinlock pattern.
3. **Missing one-shot re-entrancy guard on `boot::uefi::exit_uefi_boot_services` (`boot/uefi.rs`) — FIXED:**
   - `MEMORY_MAP_BUF` is returned as `&'static [u8]`; calling `exit_uefi_boot_services` a second time would mutably overwrite a live `&'static [u8]`.
   - **Fix:** Added `UEFI_EXITED: AtomicBool` (`swap(true)`) returning `Err(UefiBootError::AlreadyExited)` on any second call.
4. **Raw pointer FFI parameter in `mahi_exception_dispatch` (`arch/interrupts.rs:237`) — FIXED:**
   - Changed `extern "sysv64" fn mahi_exception_dispatch(frame: &mut ExceptionFrame)` to take `frame_ptr: *mut ExceptionFrame` to avoid `&mut` aliasing/provenance hazards across stack-switching scheduler transitions.
5. **Unprotected direct `serial::write_byte` / `serial::flush` (`arch/serial.rs`) — FIXED:**
   - `_print` used `cpu::without_interrupts`, but public `write_byte` and `flush` did not. Wrapped both (plus Stage 4 `write_bytes`) in `cpu::without_interrupts`.
6. **15 undocumented `unsafe` blocks / `unsafe fn`s across Stages 1–3 — ALL FIXED:**
   - `arch/cpu.rs` (7 inner `unsafe` blocks: `enable_interrupts`, `pivot_to_guarded_stack`, `write_cr0`, `write_cr3`, `write_cr4`, `read_msr`, `write_msr`).
   - `arch/acpi.rs` (2 `read_phys_bytes` call sites in `discover_madt`).
   - `arch/apic.rs` (4 MMIO helpers `lapic_read`/`lapic_write`/`ioapic_read`/`ioapic_write` lacking `# Safety` + `// SAFETY:`, plus 1 block in `init_lapic_and_ioapic`).
   - `arch/interrupts.rs` (2 inner `unsafe` blocks in `probe_expected_page_fault_read` / `probe_expected_page_fault_write`).

### Verified Sound (Audited, No Defect)
- **Spinlock interrupt-safety (`mm/heap.rs`):** `GLOBAL_HEAP::with_lock` masks local IRQs via `cpu::without_interrupts` before acquiring `self.lock`, preventing preemptive timer-IRQ deadlock on single-core BSP and remaining SMP-safe.
- **Context-switch & ISR stack alignment (`arch/interrupts.rs`, `sched/mod.rs`, `arch/cpu.rs`):**
  - Hardware aligns `RSP` to 16 bytes before pushing 5 qwords (40B); error code (8B) + vector (8B) + 15 GPRs (120B) = 176 bytes (`176 % 16 == 0`), so `call mahi_exception_dispatch` enters with `RSP % 16 == 8` (exact SysV64 ABI).
  - `spawn_kernel_thread` sets `initial_rsp = (usable_end_va & !0xF) - 176` (`% 16 == 0`), and `mahi_thread_trampoline` runs `and rsp, -16; call rax` (`RSP % 16 == 8`).
  - `pivot_to_guarded_stack` masks `aligned_top = new_stack_top & !0xF` before `call {entry}` (`RSP % 16 == 8`).
- **Timer ISR EOI ordering (`arch/interrupts.rs:244`):**
  - `apic::lapic_eoi()` runs **before** `sched::on_timer_irq(frame_rsp)`. This is verified sound and required because vector `0x20` is a DPL=0 Interrupt Gate (`RFLAGS.IF = 0` on entry, preventing nested timer IRQs while inside the scheduler), and switching directly to a freshly spawned thread via `iretq` (which sets `IF = 1`) requires the LAPIC In-Service Register (ISR) bit for `0x20` to already be cleared. Documented directly above the call site.
- **Flagged for future SMP stage (non-blocking in single-core Stages 1–4):**
  - `BootCell` / `TSS` / `PER_CPU_SYSCALL` / `ioapic_read`/`ioapic_write` assume single-core BSP execution (`IF=0`). When SMP AP bring-up is added, `TSS`/`PER_CPU` must become per-CPU arrays indexed via `GS_BASE`, and I/O APIC accesses must acquire a dedicated IRQ-safe spinlock.

## Known Limitations (Deferred to Stage 5+)
- User processes currently run synchronously one at a time via `run_user_elf64`; preemptive scheduling across multiple Ring 3 processes (updating `CR3`, `TSS.RSP0`, and `PER_CPU_SYSCALL.kernel_rsp0` inside `sched::on_timer_irq`) belongs to Stage 5.
- Reclaiming exited process page tables and user frames back to `FRAME_ALLOCATOR` (plus `waitpid`/process table lifecycle) belongs to Stage 5.
- `sys_write` currently outputs directly to COM1 serial; VFS/console/IPC descriptors and `brk`/`mmap` belong to Stage 5+.
