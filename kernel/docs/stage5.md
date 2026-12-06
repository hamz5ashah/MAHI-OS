# Mahi Kernel — Stage 5: Process Lifecycle, Ring 3 Preemption & Read-Only VirtIO-blk Storage

Stage 5 extends the experimental from-scratch Rust `no_std` x86_64 UEFI kernel (`kernel/`) with:
1. **Per-process frame & page-table reclamation** on both `sys_exit` and Ring 3 fault-kill, verified with a live loop asserting exact baseline free-frame recovery.
2. **Ring 3 preemptive round-robin scheduling** integrated into the Stage 3 LAPIC timer scheduler, switching per-thread `CR3`, `TSS.RSP0`, and `PerCpuSyscall.kernel_rsp0` across context switches.
3. **Legacy-free VirtIO 1.x PCI block driver (`virtio-blk-pci`, polled, read-only)** and a **POSIX `ustar` read-only filesystem parser** in `#![forbid(unsafe_code)]` `mahi-arch`, loading static x86_64 ELF64 user binaries directly from disk (`build/mahi-rootfs.img`).

---

## 1. Architecture & Primary Specifications

### 1.1 Per-Process Reclamation (`mahi-arch::paging::reclaim_user_address_space`, `mm/mod.rs`)
- Every Ring 3 process receives its own 4-level `PML4` (`CR3`), sharing supervisor-only kernel entries (`PML4[0]` identity/kernel image and `PML4[256..512]` higher-half stacks/heap) and keeping private user pages strictly inside `PML4[1..256]` (Intel SDM Vol. 3A §4.5).
- `reclaim_user_address_space` walks **only** `PML4[1..256]` and skips any non-user entry (`U/S = 0`), collecting every mapped 4 KiB user leaf frame (code, rodata, data, user stack) and every private user `PT`, `PD`, `PDPT`, and `user_pml4` frame.
- `mm::destroy_user_address_space(pml4_phys)` refuses to destroy `kernel_cr3` or the currently active `CR3`, then deallocates every collected frame back to `BitmapFrameAllocator`.
- `mm::free_guarded_thread_stack(region)` unmaps the per-process Ring-0 `RSP0` stack pages, invalidates their TLB entries (`invlpg`), frees their backing frames, and returns the virtual-address slot to `FREE_STACK_SLOTS` so repeated process lifecycles do not allocate new kernel page tables.

### 1.2 Ring 3 Preemptive Scheduling (`mahi-arch::sched`, `sched/mod.rs`, `arch/interrupts.rs`, `user/mod.rs`)
- `ThreadControlBlock` and `SwitchPlan` carry `cr3`, `rsp0`, and `is_user`.
- `sched::spawn_user_thread` allocates a guarded 16 KiB Ring-0 `RSP0` stack and pushes an initial Ring-3 `ExceptionFrame` (`CS = 0x23`, `SS = 0x1B`, `RFLAGS = 0x202` with `IF = 1`, `RIP = entry_point`, `RSP = user_stack_top`).
- Inside `LAPIC_TIMER` (`0x20`), `COOP_YIELD` (`0x81`), and `THREAD_EXIT` (`0x82`) interrupt gates (`IF = 0`), `sched::apply_switch_plan` updates:
  1. `TSS.RSP0` (Intel SDM Vol. 3A §8.7 Fig. 8-11) so Ring 3 -> Ring 0 hardware interrupts land on the incoming thread's kernel stack.
  2. `PerCpuSyscall.kernel_rsp0` (`gs:[0]`) so `SYSCALL` enters the incoming thread's kernel stack.
  3. `CR3` (when `next_cr3 != current_cr3`), safe because every user `PML4` shares the supervisor-only kernel mappings.
- **SWAPGS invariant under preemption:** `IA32_FMASK` masks `IF = 0` on `SYSCALL` entry, so timer preemption never occurs mid-syscall while `SWAPGS` is flipped. Outside syscalls (including all Ring 3 execution and all timer/exception ISRs), `IA32_GS_BASE == 0` and `IA32_KERNEL_GS_BASE == &PER_CPU_SYSCALL`. Scheduled Ring 3 threads calling `sys_exit` restore `IA32_GS_BASE = 0` / `IA32_KERNEL_GS_BASE = &PER_CPU_SYSCALL` before triggering `int 0x82` (`THREAD_EXIT`).
- **Deferred reaping:** Exited/fault-killed scheduled Ring 3 threads switch away to the next ready thread immediately; bootstrap `ThreadId(0)` reclaims their `CR3` address spaces and `RSP0` stacks only after `sched::all_workers_exited()`, eliminating stack/CR3 use-after-free.

### 1.3 Legacy-Free VirtIO 1.x Block Driver & POSIX `ustar` Rootfs (`mahi-arch::virtio`, `mahi-arch::tar`, `drivers/virtio_blk.rs`)
- **PCI Discovery (PCI Local Bus Spec Rev. 3.0 §3.2.2.3.2 & OASIS VirtIO 1.2 §4.1.2.1):**
  - Scans PCI buses `0..=1` via Configuration Mechanism #1 (`0xCF8`/`0xCFC`) for Vendor `0x1AF4` and Modern Non-Transitional Block Device ID `0x1042` (`0x1040 + 2`), matching QEMU `-device virtio-blk-pci,drive=mahi_rootfs,disable-legacy=on,disable-modern=off`.
  - Walks the PCI Capabilities list (`0x34`) for vendor-specific (`0x09`) VirtIO structures (`COMMON_CFG=1`, `NOTIFY_CFG=2`, `ISR_CFG=3`, `DEVICE_CFG=4`), decodes 32-bit/64-bit MMIO BARs, enables PCI `MEMORY_SPACE | BUS_MASTER | INTERRUPT_DISABLE`, and maps MMIO pages `KernelMmio` (RW+NX+PCD+PWT).
- **VirtIO 1.2 §3.1.1 Initialization & Polled I/O (§2.7, §5.2):**
  - Resets device (`status = 0`), sets `ACKNOWLEDGE | DRIVER`, validates mandatory `VIRTIO_F_VERSION_1` (bit 32) and optional `VIRTIO_BLK_F_RO` (bit 5), sets and re-verifies `FEATURES_OK`, configures split virtqueue 0 in identity-mapped physical DMA frames, sets `DRIVER_OK`.
  - Executes polled 3-descriptor `VIRTIO_BLK_T_IN` (`0`) read chains (`header` -> `data` -> `status`) with `SeqCst` memory fences around `avail.idx` updates, doorbell writes (`notify_base + queue_notify_off * notify_off_multiplier`), and `used.idx` polling.
  - Resets the device and returns all DMA frames cleanly after mounting the rootfs image.
- **POSIX.1-1988 `ustar` Read-Only Filesystem (`mahi-arch::tar`, `#![forbid(unsafe_code)]`):**
  - Verifies `"ustar\0"` magic and 512-byte header unsigned checksums, joins `prefix` + `name`, and extracts static x86_64 ELF64 binaries built into `build/mahi-rootfs.img` by `kernel/scripts/build-rootfs.py`:
    - `bin/hello.elf`, `bin/null_deref.elf`, `bin/bad_syscalls.elf`, `bin/preempt_a.elf`, `bin/preempt_b.elf`.

---

## 2. Verification (`make -C kernel check`)

1. **Host unit tests (`cargo test -p mahi-arch`):**
   - `paging::tests::reclaim_user_address_space_frees_only_user_frames_and_tables`
   - `sched::tests::ring3_user_threads_carry_distinct_cr3_and_rsp0_across_preemption`
   - `virtio::tests::*` (struct sizes, PCI caps, 64-bit BAR decode, `VIRTIO_F_VERSION_1` negotiation, 3-descriptor read chain)
   - `tar::tests::parses_ustar_archive_prefix_and_rejects_corruption`
2. **QEMU/OVMF live serial markers (`kernel/scripts/run-qemu-test.py`):**
   - `[mahi] Stage 5 VirtIO-blk+ustar rootfs mounted`
   - `[mahi-disk] Ring 3 ELF64 loaded from VirtIO-blk ustar!`
   - `[mahi] Stage 5 frame reclamation verified (cycles=8, ...)` (`final_frames == baseline_frames`)
   - `[mahi] Stage 5 Ring 3 preemptive scheduling verified` (`writes_a=6`, `writes_b=6`, `interleaves >= 2`, `preempt_switches >= 2`, `reclaimed_ok=true`)
   - `Mahi kernel up` + `isa-debug-exit` status `33`.

---

## 3. Primary Sources Cited
- **OASIS Virtual I/O Device (VIRTIO) Version 1.2 (01 July 2022):** §2.1, §2.7, §3.1.1, §4.1.2.1, §4.1.4, §5.2, §6.
- **PCI Local Bus Specification Rev. 3.0:** §3.2.2.3.2 (Configuration Mechanism #1), §6.2.2 (Command Register), §6.7 (Capabilities List).
- **IEEE Std 1003.1-1988 (POSIX.1-1988):** `ustar` Archive Interchange Format.
- **Intel 64 and IA-32 Architectures Software Developer's Manual:** Vol. 3A §4.5 (4-Level Paging), §4.10 (TLB / `CR3` / `INVLPG`), §6.14 (64-Bit Interrupt Handling), §8.7 Fig. 8-11 (64-Bit TSS `RSP0`).
