//! Stage 3 Kernel Thread Scheduler: guarded per-thread stacks, cooperative `yield_now()`
//! (`int 0x81`), and preemptive round-robin scheduling driven by LAPIC timer IRQ (`0x20`).
//!
//! All pure scheduling logic (FIFO ready queue, quantum accounting, thread states) lives in
//! `#![forbid(unsafe_code)]` `mahi_arch::sched::RoundRobinScheduler`.

use core::arch::{asm, global_asm};
use core::cell::UnsafeCell;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use mahi_arch::gdt::selectors;
use mahi_arch::sched::{RoundRobinScheduler, SchedulerStats, ThreadId};

use crate::arch::cpu;
use crate::arch::interrupts::ExceptionFrame;
use crate::mm;

const MAX_KERNEL_THREADS: usize = 16;
const WORKER_STACK_PAGES: usize = 4; // 16 KiB usable + lower & upper 4 KiB unmapped guard pages

struct SchedCell(UnsafeCell<RoundRobinScheduler<MAX_KERNEL_THREADS>>);

// SAFETY: Accessed strictly on the BSP with interrupts disabled (`without_interrupts` or inside
// Interrupt Gate handlers where hardware cleared `RFLAGS.IF = 0`).
unsafe impl Sync for SchedCell {}

static SCHEDULER: SchedCell = SchedCell(UnsafeCell::new(RoundRobinScheduler::new(2)));
static SCHED_READY: AtomicBool = AtomicBool::new(false);
static TIMER_TICKS: AtomicU64 = AtomicU64::new(0);

// Minimal x86_64 trampoline for newly spawned kernel threads.
// On `iretq` into a fresh thread:
//   - `rdi` holds `entry: extern "sysv64" fn(u64)`
//   - `rsi` holds `arg: u64`
//   - `rsp` points to the 16-byte-aligned top of the thread's guarded stack.
// Calls `entry(arg)` with strict SysV64 alignment (`RSP % 16 == 8` on entry), then triggers
// `int 0x82` (`THREAD_EXIT`) when `entry` returns so the scheduler retires the thread cleanly.
global_asm!(
    ".globl mahi_thread_trampoline",
    "mahi_thread_trampoline:",
    "    and rsp, -16",
    "    mov rax, rdi",
    "    mov rdi, rsi",
    "    call rax",
    "    int 0x82",
    "2:",
    "    hlt",
    "    jmp 2b",
);

extern "C" {
    fn mahi_thread_trampoline();
}

/// Initialize the kernel thread scheduler on the active guarded bootstrap stack (`ThreadId(0)`).
pub fn init(stack_base: u64, stack_top: u64, quantum_ticks: u32) -> Result<ThreadId, &'static str> {
    cpu::without_interrupts(|| {
        // SAFETY: Single-core BSP with IF=0.
        let sched = unsafe { &mut *SCHEDULER.0.get() };
        let id = sched
            .init_bootstrap(stack_base, stack_top, quantum_ticks)
            .map_err(|_| "failed to initialize bootstrap thread")?;
        SCHED_READY.store(true, Ordering::Release);
        Ok(id)
    })
}

/// Enable or disable LAPIC timer-driven preemptive round-robin context switching.
pub fn set_preemption_enabled(enabled: bool) {
    cpu::without_interrupts(|| {
        // SAFETY: Single-core BSP with IF=0.
        let sched = unsafe { &mut *SCHEDULER.0.get() };
        sched.set_preemption_enabled(enabled);
    });
}

/// Spawn a new Ring-0 kernel thread with a freshly allocated 16 KiB guarded stack.
pub fn spawn_kernel_thread(
    entry: extern "sysv64" fn(u64),
    arg: u64,
) -> Result<ThreadId, &'static str> {
    let stack = mm::alloc_guarded_thread_stack(WORKER_STACK_PAGES)
        .map_err(|_| "failed to allocate guarded kernel thread stack")?;

    let stack_top = stack.usable_end_va & !0xFu64;
    let frame_size = size_of::<ExceptionFrame>() as u64;
    let initial_rsp = stack_top - frame_size;

    let initial_frame = ExceptionFrame {
        r15: 0,
        r14: 0,
        r13: 0,
        r12: 0,
        r11: 0,
        r10: 0,
        r9: 0,
        r8: 0,
        rbp: 0,
        rdi: entry as usize as u64,
        rsi: arg,
        rdx: 0,
        rcx: 0,
        rbx: 0,
        rax: 0,
        vector: 0,
        error_code: 0,
        rip: mahi_thread_trampoline as *const () as usize as u64,
        cs: selectors::KERNEL_CODE.raw() as u64,
        rflags: 0x202, // IF=1, reserved bit 1 = 1
        rsp: stack_top,
        ss: selectors::KERNEL_DATA.raw() as u64,
    };

    // SAFETY: `initial_rsp` lies strictly inside our freshly mapped RW+NX guarded stack region
    // (`usable_start_va..usable_end_va`) and is 16-byte aligned.
    unsafe {
        (initial_rsp as *mut ExceptionFrame).write(initial_frame);
    }

    cpu::without_interrupts(|| {
        // SAFETY: Single-core BSP with IF=0.
        let sched = unsafe { &mut *SCHEDULER.0.get() };
        sched
            .spawn(initial_rsp, stack.usable_start_va, stack_top)
            .map_err(|_| "kernel thread table full")
    })
}

/// Voluntarily yield the CPU to the next ready kernel thread via software interrupt `0x81`.
#[inline]
pub fn yield_now() {
    // SAFETY: IDT vector `0x81` is installed as our cooperative yield Interrupt Gate.
    unsafe {
        asm!("int 0x81", options(nomem, preserves_flags));
    }
}

/// Current monotonic hardware LAPIC timer tick count.
#[inline]
pub fn ticks() -> u64 {
    TIMER_TICKS.load(Ordering::Acquire)
}

/// Snapshot of scheduler counters and active thread counts.
pub fn stats() -> SchedulerStats {
    cpu::without_interrupts(|| {
        // SAFETY: Single-core BSP with IF=0.
        let sched = unsafe { &*SCHEDULER.0.get() };
        sched.stats()
    })
}

/// Returns true once all non-bootstrap worker threads have exited.
pub fn all_workers_exited() -> bool {
    cpu::without_interrupts(|| {
        // SAFETY: Single-core BSP with IF=0.
        let sched = unsafe { &*SCHEDULER.0.get() };
        sched.all_workers_exited()
    })
}

/// Called from `arch::interrupts` on LAPIC Timer IRQ (`0x20`) with `IF = 0`.
/// Returns the `RSP` of the thread frame to restore before `iretq`.
pub fn on_timer_irq(current_rsp: u64) -> u64 {
    TIMER_TICKS.fetch_add(1, Ordering::AcqRel);
    if !SCHED_READY.load(Ordering::Acquire) {
        return current_rsp;
    }
    // SAFETY: Running inside Interrupt Gate (IF=0) on single BSP core.
    let sched = unsafe { &mut *SCHEDULER.0.get() };
    match sched.on_timer_tick(current_rsp) {
        Some(plan) => plan.next_rsp,
        None => current_rsp,
    }
}

/// Called from `arch::interrupts` on cooperative yield (`int 0x81`) with `IF = 0`.
pub fn on_coop_yield(current_rsp: u64) -> u64 {
    if !SCHED_READY.load(Ordering::Acquire) {
        return current_rsp;
    }
    // SAFETY: Running inside Interrupt Gate (IF=0) on single BSP core.
    let sched = unsafe { &mut *SCHEDULER.0.get() };
    match sched.yield_current(current_rsp) {
        Some(plan) => plan.next_rsp,
        None => current_rsp,
    }
}

/// Called from `arch::interrupts` on thread exit (`int 0x82`) with `IF = 0`.
pub fn on_thread_exit(current_rsp: u64) -> u64 {
    if !SCHED_READY.load(Ordering::Acquire) {
        return current_rsp;
    }
    // SAFETY: Running inside Interrupt Gate (IF=0) on single BSP core.
    let sched = unsafe { &mut *SCHEDULER.0.get() };
    match sched.exit_current() {
        Ok(plan) => plan.next_rsp,
        Err(_) => current_rsp,
    }
}
