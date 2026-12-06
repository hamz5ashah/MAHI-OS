//! Mahi OS Kernel — Stages 1–3: UEFI Boot, GDT/TSS/IDT, Frame Allocator, 4-Level W^X Paging,
//! Guard Pages, Kernel Heap, ACPI MADT, APIC/IOAPIC, PIT-Calibrated LAPIC Timer, Guarded Stack
//! Pivot, and Cooperative + Preemptive Round-Robin Kernel Threads.
//!
//! Zero external crates; all pure logic resides in `mahi-arch` (`#![forbid(unsafe_code)]`)
//! and all privileged hardware access is isolated to `arch/`, `boot/`, `mm/`, and `sched/`.

#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod boot;
mod drivers;
mod mm;
mod sched;
mod user;

use core::cell::UnsafeCell;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use mahi_arch::paging::GuardedRegion;
use mahi_arch::uefi_abi::{Handle, Status, SystemTable};

use crate::arch::{acpi, apic, cpu, interrupts, qemu_exit, serial};
use crate::boot::uefi::{exit_uefi_boot_services, BootInfo};

struct Stage3Handoff {
    acpi_rsdp_addr: Option<u64>,
    stack_region: GuardedRegion,
}

struct HandoffCell(UnsafeCell<Option<Stage3Handoff>>);

// SAFETY: Written once on BSP before pivoting stacks and read once immediately after.
unsafe impl Sync for HandoffCell {}

static STAGE3_HANDOFF: HandoffCell = HandoffCell(UnsafeCell::new(None));

// Lock-free trace state for Stage 3 cooperative & preemptive kernel thread verification.
static COOP_TRACE_LEN: AtomicUsize = AtomicUsize::new(0);
static COOP_TRACE: [AtomicU64; 8] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

static PREEMPT_TARGET_TICK: AtomicU64 = AtomicU64::new(0);
static PREEMPT_WORK_A: AtomicU64 = AtomicU64::new(0);
static PREEMPT_WORK_B: AtomicU64 = AtomicU64::new(0);
static PREEMPT_LAST_WORKER: AtomicU64 = AtomicU64::new(0);
static PREEMPT_INTERLEAVES: AtomicU64 = AtomicU64::new(0);

/// UEFI PE32+ image entry point (`EFI_IMAGE_ENTRY_POINT`, UEFI 2.10 Section 4.1).
#[no_mangle]
pub extern "efiapi" fn efi_main(image_handle: Handle, system_table: *mut SystemTable) -> Status {
    // Initialize COM1 (0x3F8) first so even early UEFI handoff failures are visible on serial.
    let serial_ok = serial::init();
    if serial_ok {
        serial_println!("[mahi] Stage 1 boot starting (COM1 0x3F8 115200 8N1 ready)");
    }

    // SAFETY: `image_handle` and `system_table` are supplied by UEFI firmware per Section 4.1.
    let boot_info = match unsafe { exit_uefi_boot_services(image_handle, system_table) } {
        Ok(info) => info,
        Err(err) => {
            serial_println!("[mahi] ERROR: UEFI ExitBootServices handoff failed: {}", err);
            qemu_exit::exit_failure();
        }
    };

    kernel_main(boot_info);
}

/// Safe kernel entry after UEFI Boot Services have been exited and interrupts masked.
fn kernel_main(boot: BootInfo) -> ! {
    let mem = boot.memory_summary;
    serial_println!(
        "[mahi] UEFI exited cleanly (spec rev={:#x}, fw rev={:#x})",
        boot.uefi_revision,
        boot.firmware_revision
    );
    serial_println!(
        "[mahi] Memory map: {} descriptors ({} bytes, stride={}B, ver={})",
        mem.descriptor_count,
        boot.memory_map_bytes,
        boot.descriptor_size,
        boot.descriptor_version
    );
    serial_println!(
        "[mahi] RAM summary: conventional={} MiB, boot-reclaim={} MiB, total-usable={} MiB, highest={:#x}",
        mem.conventional_bytes / (1024 * 1024),
        mem.reclaimable_boot_bytes / (1024 * 1024),
        mem.total_usable_bytes / (1024 * 1024),
        mem.highest_usable_addr
    );

    // Switch away from OVMF's firmware GDT/IDT onto our own GDT + 64-bit TSS (IST1) + 256-entry IDT.
    interrupts::init_tables();
    serial_println!("[mahi] Loaded Mahi GDT (CS=0x08, DS=0x10, TSS=0x28/IST1) and 256-entry IDT");

    // Prove our own IDT is active and returns cleanly from exceptions (`#BP`, vector 3).
    if !interrupts::run_idt_selftest() {
        serial_println!("[mahi] ERROR: IDT #BP self-test did not execute handler");
        qemu_exit::exit_failure();
    }
    serial_println!("[mahi] IDT self-test passed (int3 -> handler -> iretq)");

    // Enable architectural CPU security mitigations supported by this CPU (WP, NXE, SMEP, SMAP).
    // SAFETY: Running in Ring 0 on supervisor-only identity page tables with interrupts disabled.
    let (features, hardening) = unsafe { cpu::apply_cpu_hardening() };
    serial_println!(
        "[mahi] CPU security: CPUID(NX={}, SMEP={}, SMAP={}) -> active(WP={}, NXE={}, SMEP={}, SMAP={})",
        features.nx,
        features.smep,
        features.smap,
        hardening.wp_enabled,
        hardening.nxe_enabled,
        hardening.smep_enabled,
        hardening.smap_enabled
    );

    // Stage 2: Physical frame allocator, 4-level W^X page tables, guard pages, and kernel heap.
    // SAFETY: Called once on BSP after GDT/IDT and CR0.WP/EFER.NXE are active with IF=0.
    let stage2 = match unsafe { mm::init_stage2(&boot) } {
        Ok(summary) => summary,
        Err(err) => {
            serial_println!("[mahi] ERROR: Stage 2 memory init failed: {:?}", err);
            qemu_exit::exit_failure();
        }
    };

    // Stage 3: Pivot off the UEFI boot stack onto Mahi's Stage 2 guarded kernel stack.
    // SAFETY: Single-core BSP with IF=0; `stage2.stack_region` is mapped RW+NX with guard pages.
    unsafe {
        *STAGE3_HANDOFF.0.get() = Some(Stage3Handoff {
            acpi_rsdp_addr: boot.acpi_rsdp_addr,
            stack_region: stage2.stack_region,
        });
        cpu::pivot_to_guarded_stack(stage2.stack_region.usable_end_va, stage3_on_guarded_stack, 0);
    }
}

extern "sysv64" fn stage3_on_guarded_stack(_arg: u64) -> ! {
    // SAFETY: Single-core BSP reading once-initialized handoff payload.
    let handoff = unsafe { (*STAGE3_HANDOFF.0.get()).take() }.unwrap_or_else(|| {
        serial_println!("[mahi] ERROR: Stage 3 handoff missing");
        qemu_exit::exit_failure();
    });

    // 1. Verify RSP is strictly inside our Stage 2 guarded kernel stack bounds.
    let rsp = cpu::read_rsp();
    let stack = handoff.stack_region;
    if rsp < stack.usable_start_va || rsp >= stack.usable_end_va {
        serial_println!(
            "[mahi] ERROR: Stage 3 RSP={:#x} outside guarded stack {:#x}..{:#x}",
            rsp,
            stack.usable_start_va,
            stack.usable_end_va
        );
        qemu_exit::exit_failure();
    }
    serial_println!(
        "[mahi] Stage 3 guarded stack active (RSP={:#x}, bounds={:#x}..{:#x})",
        rsp,
        stack.usable_start_va,
        stack.usable_end_va
    );

    // 2. Parse ACPI RSDP -> XSDT/RSDT -> MADT from UEFI Configuration Table.
    let (rsdp, madt) = match acpi::discover_madt(handoff.acpi_rsdp_addr) {
        Ok(pair) => pair,
        Err(err) => {
            serial_println!("[mahi] ERROR: Stage 3 ACPI MADT discovery failed: {:?}", err);
            qemu_exit::exit_failure();
        }
    };
    serial_println!(
        "[mahi] Stage 3 ACPI: RSDP rev={} -> MADT (lapic={:#x}, cpus={}, ioapics={}, isos={}, pcat_compat={})",
        rsdp.revision,
        madt.lapic_addr,
        madt.local_apics().len(),
        madt.io_apics().len(),
        madt.isos().len(),
        madt.has_legacy_pic()
    );

    // 3. Disable legacy 8259A PIC and initialize Local APIC + I/O APIC MMIO.
    // SAFETY: BSP with IF=0, Stage 2 paging & Stage 3 IDT vectors active.
    let apic_hw = match unsafe { apic::init_lapic_and_ioapic(&madt) } {
        Ok(info) => info,
        Err(msg) => {
            serial_println!("[mahi] ERROR: Stage 3 APIC init failed: {}", msg);
            qemu_exit::exit_failure();
        }
    };
    serial_println!(
        "[mahi] Stage 3 APIC: 8259 PIC disabled, LAPIC enabled (base={:#x}, id={}, ver={:#x}, max_lvt={}), IOAPIC masked (id={}, ver={:#x}, redir={})",
        apic_hw.lapic_base,
        apic_hw.lapic_id,
        apic_hw.lapic_version,
        apic_hw.lapic_max_lvt,
        apic_hw.ioapic_id,
        apic_hw.ioapic_version,
        apic_hw.ioapic_redir_count
    );

    // 4. Calibrate LAPIC timer against PIT Channel 2 (10 ms reference) and run periodic 100 Hz IRQs.
    let initial_count = match apic::calibrate_and_start_lapic_timer(100) {
        Ok(cnt) => cnt,
        Err(msg) => {
            serial_println!("[mahi] ERROR: Stage 3 LAPIC timer calibration failed: {}", msg);
            qemu_exit::exit_failure();
        }
    };

    // Enable hardware interrupts (`STI`) and wait for at least 5 live LAPIC timer ticks.
    // SAFETY: 8259 PIC is masked, IOAPIC is masked, IDT vector 0x20 & 0xFF are installed.
    unsafe {
        cpu::enable_interrupts();
    }
    let mut hlt_guard = 0u32;
    while sched::ticks() < 5 {
        cpu::halt_once();
        hlt_guard += 1;
        if hlt_guard > 10_000 {
            serial_println!("[mahi] ERROR: LAPIC timer IRQ did not fire");
            qemu_exit::exit_failure();
        }
    }
    serial_println!(
        "[mahi] Stage 3 timer: PIT-calibrated LAPIC periodic IRQ verified (ticks={}, initial_count={}, vec=0x20)",
        sched::ticks(),
        initial_count
    );

    // 5. Initialize round-robin scheduler and verify cooperative kernel threads (`yield_now()`).
    if let Err(msg) = sched::init(stack.usable_start_va, stack.usable_end_va, 2) {
        serial_println!("[mahi] ERROR: Stage 3 scheduler init failed: {}", msg);
        qemu_exit::exit_failure();
    }
    sched::set_preemption_enabled(false);

    if let Err(msg) = sched::spawn_kernel_thread(coop_worker, 1) {
        serial_println!("[mahi] ERROR: failed to spawn coop worker 1: {}", msg);
        qemu_exit::exit_failure();
    }
    if let Err(msg) = sched::spawn_kernel_thread(coop_worker, 2) {
        serial_println!("[mahi] ERROR: failed to spawn coop worker 2: {}", msg);
        qemu_exit::exit_failure();
    }

    while !sched::all_workers_exited() {
        sched::yield_now();
    }

    let trace_len = COOP_TRACE_LEN.load(Ordering::Acquire);
    let mut expected_ok = trace_len == 8;
    for i in 0..8 {
        let want = if i % 2 == 0 { 1 } else { 2 };
        if COOP_TRACE[i].load(Ordering::Acquire) != want {
            expected_ok = false;
        }
    }
    let coop_stats = sched::stats();
    if !expected_ok || coop_stats.cooperative_switches < 8 {
        serial_println!(
            "[mahi] ERROR: Stage 3 cooperative thread trace failed (len={}, switches={})",
            trace_len,
            coop_stats.cooperative_switches
        );
        qemu_exit::exit_failure();
    }
    serial_println!(
        "[mahi] Stage 3 cooperative threads verified (2 workers, interleaved yields={}, coop_switches={})",
        trace_len,
        coop_stats.cooperative_switches
    );

    // 6. Verify preemptive round-robin scheduling with 2 non-yielding CPU-bound worker threads.
    let target_tick = sched::ticks() + 14;
    PREEMPT_TARGET_TICK.store(target_tick, Ordering::Release);
    PREEMPT_WORK_A.store(0, Ordering::Release);
    PREEMPT_WORK_B.store(0, Ordering::Release);
    PREEMPT_LAST_WORKER.store(0, Ordering::Release);
    PREEMPT_INTERLEAVES.store(0, Ordering::Release);

    if let Err(msg) = sched::spawn_kernel_thread(preempt_worker, 1) {
        serial_println!("[mahi] ERROR: failed to spawn preempt worker 1: {}", msg);
        qemu_exit::exit_failure();
    }
    if let Err(msg) = sched::spawn_kernel_thread(preempt_worker, 2) {
        serial_println!("[mahi] ERROR: failed to spawn preempt worker 2: {}", msg);
        qemu_exit::exit_failure();
    }

    sched::set_preemption_enabled(true);
    while !sched::all_workers_exited() {
        cpu::halt_once();
    }
    sched::set_preemption_enabled(false);

    let final_stats = sched::stats();
    let work_a = PREEMPT_WORK_A.load(Ordering::Acquire);
    let work_b = PREEMPT_WORK_B.load(Ordering::Acquire);
    let interleaves = PREEMPT_INTERLEAVES.load(Ordering::Acquire);
    if final_stats.preemptive_switches < 4 || work_a == 0 || work_b == 0 || interleaves < 3 {
        serial_println!(
            "[mahi] ERROR: Stage 3 preemptive round-robin failed (switches={}, interleaves={}, work_a={}, work_b={})",
            final_stats.preemptive_switches,
            interleaves,
            work_a,
            work_b
        );
        qemu_exit::exit_failure();
    }
    serial_println!(
        "[mahi] Stage 3 preemptive round-robin verified (2 non-yielding workers, preempt_switches={}, interleaves={}, ticks={})",
        final_stats.preemptive_switches,
        interleaves,
        sched::ticks()
    );

    // Stage 4: Ring 3 user mode, per-process CR3, static ELF64 loader, SYSCALL/SYSRET,
    // audited SMAP-safe copy_from_user/copy_to_user, user fault isolation, and syscall validation.
    cpu::disable_interrupts();
    if let Err(msg) = user::run_stage4_selftests() {
        serial_println!("[mahi] ERROR: Stage 4 user-mode selftest failed: {}", msg);
        qemu_exit::exit_failure();
    }

    // Stage 5: Legacy-free VirtIO 1.x block driver + POSIX ustar rootfs, full frame & page-table
    // reclamation self-test, and Ring 3 preemptive round-robin scheduling (CR3 + TSS.RSP0).
    cpu::disable_interrupts();
    if let Err(msg) = user::run_stage5_selftests() {
        serial_println!("[mahi] ERROR: Stage 5 lifecycle/storage selftest failed: {}", msg);
        qemu_exit::exit_failure();
    }

    // Clean shutdown after all Stage 1–5 self-tests passed.
    cpu::disable_interrupts();
    serial_println!("Mahi kernel up");
    qemu_exit::exit_success()
}

/// Cooperative worker: records its ID and yields voluntarily 4 times.
extern "sysv64" fn coop_worker(worker_id: u64) {
    for _ in 0..4 {
        let idx = COOP_TRACE_LEN.fetch_add(1, Ordering::AcqRel);
        if idx < COOP_TRACE.len() {
            COOP_TRACE[idx].store(worker_id, Ordering::Release);
        }
        sched::yield_now();
    }
}

/// Non-yielding CPU-bound worker: spins until `PREEMPT_TARGET_TICK` without ever calling `yield_now()`.
/// Only LAPIC hardware timer preemption can interleave worker 1 and worker 2.
extern "sysv64" fn preempt_worker(worker_id: u64) {
    let target = PREEMPT_TARGET_TICK.load(Ordering::Acquire);
    while sched::ticks() < target {
        if worker_id == 1 {
            PREEMPT_WORK_A.fetch_add(1, Ordering::Relaxed);
        } else {
            PREEMPT_WORK_B.fetch_add(1, Ordering::Relaxed);
        }
        let prev = PREEMPT_LAST_WORKER.swap(worker_id, Ordering::AcqRel);
        if prev != 0 && prev != worker_id {
            PREEMPT_INTERLEAVES.fetch_add(1, Ordering::AcqRel);
        }
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    cpu::disable_interrupts();
    serial_println!();
    serial_println!("[mahi] KERNEL PANIC: {}", info);
    qemu_exit::exit_failure()
}
