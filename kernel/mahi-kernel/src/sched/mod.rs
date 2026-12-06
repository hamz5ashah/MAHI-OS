//! Stage 3 & Stage 5 Preemptive Round-Robin Scheduler:
//! - Guarded per-thread Ring-0 stacks (`TSS.RSP0` + `PerCpuSyscall.kernel_rsp0`)
//! - Cooperative `yield_now()` (`int 0x81`), thread exit (`int 0x82`), and LAPIC timer preemption (`0x20`)
//! - Stage 5 Ring 3 process integration: switches per-thread `CR3`, `TSS.RSP0`, and syscall `RSP0`
//!   in the interrupt context-switch path.
//!
//! All pure scheduling logic lives in `#![forbid(unsafe_code)]` `mahi_arch::sched::RoundRobinScheduler`.

use core::arch::{asm, global_asm};
use core::cell::UnsafeCell;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use mahi_arch::gdt::selectors;
use mahi_arch::paging::GuardedRegion;
use mahi_arch::sched::{RoundRobinScheduler, SchedulerStats, SwitchPlan, ThreadControlBlock, ThreadId};
use mahi_arch::syscall::rflags;

use crate::arch::{cpu, interrupts};
use crate::arch::interrupts::ExceptionFrame;
use crate::mm::LoadedUserImage;
use crate::{mm, user};

const MAX_KERNEL_THREADS: usize = 16;
const WORKER_STACK_PAGES: usize = 4; // 16 KiB usable + lower & upper 4 KiB unmapped guard pages

struct SchedCell(UnsafeCell<RoundRobinScheduler<MAX_KERNEL_THREADS>>);

// SAFETY: Accessed strictly on the BSP with interrupts disabled (`without_interrupts` or inside
// Interrupt Gate handlers where hardware cleared `RFLAGS.IF = 0`).
unsafe impl Sync for SchedCell {}

static SCHEDULER: SchedCell = SchedCell(UnsafeCell::new(RoundRobinScheduler::new(2)));
static SCHED_LOCK: AtomicBool = AtomicBool::new(false);
static SCHED_READY: AtomicBool = AtomicBool::new(false);
static TIMER_TICKS: AtomicU64 = AtomicU64::new(0);

#[inline]
fn with_scheduler<R>(f: impl FnOnce(&mut RoundRobinScheduler<MAX_KERNEL_THREADS>) -> R) -> R {
    cpu::without_interrupts(|| {
        while SCHED_LOCK
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        // SAFETY: Exclusive access serialized by `SCHED_LOCK` with local IRQs disabled.
        let result = f(unsafe { &mut *SCHEDULER.0.get() });
        SCHED_LOCK.store(false, Ordering::Release);
        result
    })
}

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

/// Initialize the thread scheduler on the active guarded bootstrap stack (`ThreadId(0)`),
/// binding the kernel's root `CR3` and bootstrap `RSP0`.
pub fn init(stack_base: u64, stack_top: u64, quantum_ticks: u32) -> Result<ThreadId, &'static str> {
    let kernel_cr3 = mm::kernel_pml4_phys();
    let aligned_top = stack_top & !0xFu64;
    with_scheduler(|sched| {
        let id = sched
            .init_bootstrap_with_cr3(stack_base, aligned_top, kernel_cr3, quantum_ticks)
            .map_err(|_| "failed to initialize bootstrap thread")?;
        SCHED_READY.store(true, Ordering::Release);
        Ok(id)
    })
}

/// Enable or disable LAPIC timer-driven preemptive round-robin context switching.
pub fn set_preemption_enabled(enabled: bool) {
    with_scheduler(|sched| {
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

    with_scheduler(|sched| {
        sched
            .spawn(initial_rsp, stack.usable_start_va, stack_top)
            .map_err(|_| "kernel thread table full")
    })
}

/// Spawn a Ring-3 user process integrated into the Stage 3/5 preemptive scheduler.
/// Allocates a dedicated guarded 16 KiB Ring-0 `RSP0` stack, builds an initial Ring-3 `iretq`
/// frame (`CS = 0x23`, `SS = 0x1B`, `RFLAGS = 0x202`), and registers the process's private `CR3`.
pub fn spawn_user_thread(loaded: &LoadedUserImage) -> Result<(ThreadId, GuardedRegion), &'static str> {
    let kstack = mm::alloc_guarded_thread_stack(WORKER_STACK_PAGES)
        .map_err(|_| "failed to allocate Ring 3 thread RSP0 stack")?;

    let rsp0 = kstack.usable_end_va & !0xFu64;
    let frame_size = size_of::<ExceptionFrame>() as u64;
    let initial_rsp = rsp0 - frame_size;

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
        rdi: 0,
        rsi: 0,
        rdx: 0,
        rcx: 0,
        rbx: 0,
        rax: 0,
        vector: 0,
        error_code: 0,
        rip: loaded.entry_point,
        cs: selectors::USER_CODE.raw() as u64,
        rflags: rflags::USER_DEFAULT,
        rsp: loaded.user_stack_top,
        ss: selectors::USER_DATA.raw() as u64,
    };

    // SAFETY: `initial_rsp` lies strictly inside our freshly mapped RW+NX guarded kernel stack
    // (`usable_start_va..usable_end_va`) and is 16-byte aligned.
    unsafe {
        (initial_rsp as *mut ExceptionFrame).write(initial_frame);
    }

    let tid = with_scheduler(|sched| {
        sched
            .spawn_with_context(
                initial_rsp,
                kstack.usable_start_va,
                rsp0,
                loaded.pml4_phys,
                rsp0,
                true,
            )
            .map_err(|_| "thread table full")
    })?;

    Ok((tid, kstack))
}

/// Voluntarily yield the CPU to the next ready thread via software interrupt `0x81`.
#[inline]
pub fn yield_now() {
    // SAFETY: IDT vector `0x81` is installed as our cooperative yield Interrupt Gate.
    // Intentionally omits `nomem` so the compiler acts as a full memory barrier across switches.
    unsafe {
        asm!("int 0x81", options(preserves_flags));
    }
}

/// Retire the currently executing scheduled thread via software interrupt `0x82` (`THREAD_EXIT`).
pub fn exit_current_thread() -> ! {
    // SAFETY: IDT vector `0x82` is installed as our thread-exit Interrupt Gate; it switches
    // to the next ready thread and never returns to the retired thread.
    unsafe {
        asm!("int 0x82", options(noreturn));
    }
}

/// Current monotonic hardware LAPIC timer tick count.
#[inline]
pub fn ticks() -> u64 {
    TIMER_TICKS.load(Ordering::Acquire)
}

/// Snapshot of scheduler counters and active thread counts.
pub fn stats() -> SchedulerStats {
    with_scheduler(|sched| sched.stats())
}

/// Returns true once all non-bootstrap worker/user threads have exited.
pub fn all_workers_exited() -> bool {
    with_scheduler(|sched| sched.all_workers_exited())
}

/// Inspect the currently running thread's `ThreadControlBlock`.
pub fn current_thread_info() -> Option<ThreadControlBlock> {
    with_scheduler(|sched| {
        let id = sched.current_thread()?;
        sched.thread_info(id)
    })
}

/// Returns true if the currently scheduled thread is a Ring 3 user thread.
pub fn current_thread_is_user() -> bool {
    current_thread_info().map(|t| t.is_user).unwrap_or(false)
}

/// Apply hardware context-switch state (`TSS.RSP0`, `PerCpuSyscall.kernel_rsp0`, and `CR3`)
/// for `plan` while running inside an Interrupt Gate (`IF = 0`), then return `plan.next_rsp`.
fn apply_switch_plan(plan: SwitchPlan) -> u64 {
    if plan.next_rsp0 != 0 {
        let _ = interrupts::set_tss_rsp0(plan.next_rsp0);
        user::set_current_kernel_rsp0(plan.next_rsp0);
    }
    if plan.next_cr3 != 0 {
        let cur_cr3 = cpu::read_cr3() & !0xFFF;
        if cur_cr3 != plan.next_cr3 {
            // SAFETY: Every user/kernel PML4 shares supervisor-only `PML4[0]` and `PML4[256..512]`
            // (kernel `.text`/`.data`, IDT, GDT, TSS, and all guarded kernel stacks), and `IF = 0`.
            unsafe {
                cpu::write_cr3(plan.next_cr3);
            }
        }
    }
    plan.next_rsp
}

/// Called from `arch::interrupts` on LAPIC Timer IRQ (`0x20`) with `IF = 0`.
/// Returns the `RSP` of the thread frame to restore before `iretq`.
pub fn on_timer_irq(current_rsp: u64) -> u64 {
    TIMER_TICKS.fetch_add(1, Ordering::AcqRel);
    if !SCHED_READY.load(Ordering::Acquire) {
        return current_rsp;
    }
    let plan = with_scheduler(|sched| sched.on_timer_tick(current_rsp));
    match plan {
        Some(p) => apply_switch_plan(p),
        None => current_rsp,
    }
}

/// Called from `arch::interrupts` on cooperative yield (`int 0x81`) with `IF = 0`.
pub fn on_coop_yield(current_rsp: u64) -> u64 {
    if !SCHED_READY.load(Ordering::Acquire) {
        return current_rsp;
    }
    let plan = with_scheduler(|sched| sched.yield_current(current_rsp));
    match plan {
        Some(p) => apply_switch_plan(p),
        None => current_rsp,
    }
}

/// Called from `arch::interrupts` on thread exit (`int 0x82`) or faulting Ring-3 thread kill (`IF = 0`).
pub fn on_thread_exit(current_rsp: u64) -> u64 {
    if !SCHED_READY.load(Ordering::Acquire) {
        return current_rsp;
    }
    let plan = with_scheduler(|sched| sched.exit_current().ok());
    match plan {
        Some(p) => apply_switch_plan(p),
        None => current_rsp,
    }
}
