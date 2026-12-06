# Mahi Kernel — Stage 3 Design Note: ACPI, APIC, Timer, Guarded Stack & Kernel Threads

## Scope & Acceptance Gate
Stage 3 brings up platform hardware discovery, interrupt controllers, calibrated periodic timer ticks, the higher-half guarded kernel stack, and kernel thread scheduling:
1. **ACPI RSDP / XSDT / MADT parsing** from the UEFI Configuration Table (`mahi-arch/src/uefi_abi.rs`, `mahi-arch/src/acpi.rs`, `mahi-kernel/src/arch/acpi.rs`).
2. **Legacy 8259A PIC disable** (remap vectors to `0x20..0x2F` and mask all 16 IRQ lines) followed by **Local APIC + I/O APIC MMIO setup** mapped uncacheable (`KernelMmio`: `RW+NX+PCD+PWT`) (`mahi-arch/src/apic.rs`, `mahi-kernel/src/arch/apic.rs`).
3. **PIT Channel 2 calibration & LAPIC periodic timer** at `100 Hz` on vector `0x20`, verified with live hardware IRQs (`STI` + `HLT`).
4. **Guarded kernel stack pivot** onto the Stage 2 higher-half stack (`0xFFFF_9000_0000_1000..0xFFFF_9000_0001_1000`, flanked by unmapped 4 KiB lower and upper guard pages).
5. **Cooperative kernel threads (`yield_now()` via `int 0x81`)** followed by **preemptive round-robin scheduling** driven by LAPIC timer IRQ `0x20` (`mahi-arch/src/sched.rs`, `mahi-kernel/src/sched/mod.rs`), with per-thread 16 KiB guarded stacks.
6. **Automated verification:** 29 host unit tests (`cargo test -p mahi-arch`) and live QEMU/OVMF serial assertions (`make -C kernel check`, 17 required markers, `isa-debug-exit` status `33`).

## Primary Specifications Cited
- **UEFI Specification Version 2.10:**
  - **§4.3 (`EFI_SYSTEM_TABLE`) & §4.6 (`EFI_CONFIGURATION_TABLE`):** `NumberOfTableEntries` (`+0x68`), `ConfigurationTable` (`+0x70`), `EFI_ACPI_20_TABLE_GUID` (`{8868E871-E4F1-11D3-BC22-0080C73C8881}`), and fallback `ACPI_TABLE_GUID` (`{EB9D2D30-2D88-11D3-9A16-0090273FC14D}`).
- **ACPI Specification Version 6.5:**
  - **§5.2.5.3 (Root System Description Pointer — RSDP):** `"RSD PTR "` signature, v1 20-byte checksum, v2 36-byte extended checksum, `RsdtAddress` (32-bit), `XsdtAddress` (64-bit).
  - **§5.2.6 (System Description Table Header):** 36-byte `DESCRIPTION_HEADER` (`Signature`, `Length`, `Revision`, `Checksum`).
  - **§5.2.7–§5.2.8 (RSDT & XSDT):** 32-bit / 64-bit physical table pointer arrays.
  - **§5.2.12 (Multiple APIC Description Table — MADT, `"APIC"`):** 32-bit Local Interrupt Controller Address, `Flags` bit 0 (`PCAT_COMPAT`), Type `0` Processor Local APIC, Type `1` I/O APIC, Type `2` Interrupt Source Override, Type `4` Local APIC NMI, Type `5` 64-bit Local APIC Address Override.
- **Intel 64 and IA-32 Architectures Software Developer's Manual, Vol. 3A:**
  - **§6.12.1.2 & §6.14.2 (64-Bit Interrupt Stack Frame):** hardware-pushed `SS`, `RSP`, `RFLAGS`, `CS`, `RIP` and `IRETQ` restoration (used uniformly for hardware timer preemption and software `int 0x81`/`0x82` thread transitions).
  - **§10.4.1 (Local APIC Registers — Table 10-1):** strong uncacheable MMIO mapping requirement (`PCD | PWT`), 16-byte aligned 32-bit register accesses (`ID 0x020`, `VERSION 0x030`, `TPR 0x080`, `EOI 0x0B0`, `SVR 0x0F0`, `LVT_TIMER 0x320`, `TIMER_ICR 0x380`, `TIMER_CCR 0x390`, `TIMER_DCR 0x3E0`).
  - **§10.4.4 (`IA32_APIC_BASE` MSR `0x1B`):** bit 8 `BSP`, bit 11 `Global APIC Enable`, bits `MAXPHYADDR-1:12` APIC base physical address.
  - **§10.5.1 (LVT Registers) & §10.5.4 (APIC Timer):** Timer Mode bits `18:17` (`00` one-shot, `01` periodic), Mask bit `16`, Divide Configuration Register (`0x3E0`, `0x3` = divide by 16).
  - **§10.8.5 (End-Of-Interrupt Register):** writing `0` to `EOI` (`0x0B0`) after servicing fixed interrupts; **not** writing EOI on spurious interrupts.
  - **§10.9 (Spurious Interrupt Vector Register — `0x0F0`):** bit 8 `APIC Software Enable` + spurious vector `0xFF` (`0x1FF`).
- **Intel 82093AA I/O APIC Datasheet (§3.0–§3.2):**
  - `IOREGSEL` (`+0x00`) / `IOWIN` (`+0x10`), `IOAPICID` (`0x00`), `IOAPICVER` (`0x01`, bits `23:16` = Max Redirection Entry), and 64-bit redirection entries (`0x10 + 2*n`) masked via bit `16`.
- **Intel 8259A Programmable Interrupt Controller & Intel 8254 PIT Datasheets:**
  - Dual 8259A remap (`0x20/0x21`, `0xA0/0xA1`, ICW1–ICW4 -> vectors `0x20..0x2F`) and full IRQ mask (`OCW1 = 0xFF`).
  - PIT Channel 2 (`1_193_182 Hz`, command port `0x43`, data port `0x42`, System Control Port B `0x61` gate bit 0 / speaker disable bit 1 / output status bit 5) used as a one-shot `10 ms` calibration window (`reload = 11_932`).

## Architecture & Security Decisions
- **`#![forbid(unsafe_code)]` pure core in `mahi-arch`:**
  - `uefi_abi.rs`: `find_acpi_rsdp` scans `EFI_CONFIGURATION_TABLE` entries preferring `EFI_ACPI_20_TABLE_GUID` over legacy `ACPI_TABLE_GUID`.
  - `acpi.rs`: byte-slice RSDP v1/v2 checksum verification, SDT header + checksum validation, `RootSdtIter`, and full `MadtInfo` decoding with zero pointer arithmetic.
  - `apic.rs`: Intel SDM register/bitmask encoders and PIT-to-LAPIC calibration math (`calibrate_lapic_initial_count`).
  - `sched.rs`: `RoundRobinScheduler<MAX_THREADS>` with deterministic FIFO ready queue, slot reuse after exit, explicit cooperative yield vs timer-quantum preemption accounting, and host unit tests covering fairness, quantum gating, and table overflow.
- **Minimal audited `unsafe` in `mahi-kernel`:**
  - `arch/cpu.rs`: `pivot_to_guarded_stack` switches `RSP` onto the Stage 2 guarded stack (`0xFFFF_9000_0001_1000`, clearing `RBP = 0`) and never returns to the old UEFI stack.
  - `arch/interrupts.rs`: unified `ExceptionFrame` context switch — `mahi_common_isr_stub` saves all 15 GPRs, passes `RSP` (`*mut ExceptionFrame`) to `mahi_dispatch_interrupt`, and sets `RSP = RAX` before popping GPRs and executing `IRETQ`. Both LAPIC timer preemption (`vec 0x20`) and cooperative yield/exit (`vec 0x81`, `vec 0x82`) share this single audited switch path.
  - `arch/serial.rs` & `mm/heap.rs`: serial writes and `GLOBAL_HEAP` spinlock wrap critical sections in `cpu::without_interrupts` so preemptive timer IRQs cannot deadlock or interleave lock holders.
  - `sched/mod.rs`: each spawned kernel thread gets its own freshly mapped 16 KiB RW+NX stack flanked by unmapped 4 KiB lower and upper guard pages (`mm::alloc_guarded_thread_stack(4)`), entered via `mahi_thread_trampoline` (which guarantees 16-byte ABI stack alignment and invokes `int 0x82` on return).

## Verified QEMU/OVMF Boot Markers (`make -C kernel check`)
Verified on QEMU `q35` + OVMF (`make -C kernel check`):
- `29 passed; 0 failed` host unit tests in `mahi-arch`
- `0` compiler warnings in `mahi-kernel` (`x86_64-unknown-uefi`, release)
- `17/17` live QEMU/OVMF serial markers matched (`exit=33`), including:
  - Stage 3 guarded stack active (`RSP=0xffff9000000104c0` within `0xffff900000001000..0xffff900000011000`)
  - ACPI RSDP rev=2 -> MADT (`lapic=0xfee00000`, `cpus=1`, `ioapics=1`, `isos=5`, `pcat_compat=true`)
  - 8259 PIC disabled, LAPIC enabled (`id=0`, `ver=0x14`, `max_lvt=6`), IOAPIC masked (`id=0`, `ver=0x20`, `redir=24`)
  - PIT-calibrated 100 Hz periodic LAPIC timer IRQ verified (`vec=0x20`, `ticks>=5`)
  - Cooperative threads verified (`2 workers`, exact alternating trace `[1,2,1,2,1,2,1,2]`, `interleaved yields=8`)
  - Preemptive round-robin verified (`2 non-yielding workers`, `preempt_switches>=4`, `interleaves>=3`)
  - `Mahi kernel up`

## Known Limitations (Deferred to Stage 4+)
- Single-core BSP bring-up only (SMP AP startup via INIT-SIPI-SIPI and per-CPU GS-base scheduler queues come later).
- All threads currently run in Ring 0 kernel space sharing Mahi's kernel CR3; Ring 3 user processes, per-process address spaces, `SYSCALL`/`SYSRET`, and IPC belong to Stage 4.
- Reclaiming exited thread stack frames back to `FRAME_ALLOCATOR` is deferred until Stage 4 adds an explicit reaper/join lifecycle.
