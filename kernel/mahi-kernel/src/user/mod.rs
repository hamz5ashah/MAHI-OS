//! Stage 4 Ring 3 User Mode, `SYSCALL`/`SYSRET` (`SWAPGS` per-CPU stack), audited
//! SMAP-safe `copy_from_user`/`copy_to_user` with hardware `#PF` recovery, and Ring 3 runner.
//!
//! Primary references:
//! - Intel SDM Vol. 2B (`SYSCALL`, `SYSRET`, `SWAPGS`, `STAC`, `CLAC`)
//! - Intel SDM Vol. 3A §4.6 (SMAP & `RFLAGS.AC`), §5.8.8 (Fast System Calls), §8.7 (64-bit TSS)
//! - Intel SDM Vol. 4 Table 2-2 (`IA32_EFER`, `IA32_STAR`, `IA32_LSTAR`, `IA32_FMASK`,
//!   `IA32_GS_BASE`, `IA32_KERNEL_GS_BASE`).

use alloc::vec::Vec;
use core::arch::global_asm;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use mahi_arch::elf::encode_static_elf64;
use mahi_arch::frame::PAGE_SIZE;
use mahi_arch::gdt::selectors;
use mahi_arch::paging::PageFaultError;
use mahi_arch::security::bits::CR4_SMAP;
use mahi_arch::syscall::{
    encode_mahi_star, errno, is_valid_user_return_rip, nr, rflags, sanitize_user_rflags,
    validate_sys_write_args, validate_user_range, verify_star_selectors, EFER_SCE, IA32_EFER_MSR,
    IA32_FMASK_MSR, IA32_GS_BASE_MSR, IA32_KERNEL_GS_BASE_MSR, IA32_LSTAR_MSR, IA32_STAR_MSR,
    USER_DEFAULT_CODE_BASE,
};
use mahi_arch::tar;

use crate::arch::interrupts::ExceptionFrame;
use crate::arch::{cpu, interrupts, serial};
use crate::drivers::virtio_blk::VirtioBlkDevice;
use crate::{mm, sched, serial_println};

/// Per-CPU `SWAPGS` scratch area (`IA32_KERNEL_GS_BASE` points here when Ring 3 is active).
///
/// Field offsets are referenced directly by `mahi_syscall_entry` (`gs:[0]`, `gs:[8]`):
/// - `+0`: `kernel_rsp0` — 16-byte-aligned top of the active user thread's Ring-0 kernel stack.
/// - `+8`: `user_rsp_scratch` — temporary slot holding Ring-3 `RSP` during `SYSCALL` prologue.
#[repr(C, align(16))]
struct PerCpuSyscall {
    kernel_rsp0: u64,
    user_rsp_scratch: u64,
}

struct PerCpuCell(UnsafeCell<PerCpuSyscall>);

// SAFETY: Accessed only on single-core BSP with `IF = 0` (`SYSCALL` clears IF via FMASK,
// kernel runner updates under `CLI`).
unsafe impl Sync for PerCpuCell {}

static PER_CPU_SYSCALL: PerCpuCell = PerCpuCell(UnsafeCell::new(PerCpuSyscall {
    kernel_rsp0: 0,
    user_rsp_scratch: 0,
}));

/// Saved callee-saved registers + kernel `RSP`/`RIP` for synchronous `run_user_elf64` return.
#[repr(C, align(16))]
struct KernelReturnCtx {
    rbx: u64,
    rbp: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,
    rsp: u64,
    rip: u64,
}

struct ReturnCtxCell(UnsafeCell<KernelReturnCtx>);

// SAFETY: Written once by `mahi_enter_user_mode` with `IF = 0` and read once when the active
// user process exits via `sys_exit` or faults via Ring-3 exception.
unsafe impl Sync for ReturnCtxCell {}

static KERNEL_RETURN_CTX: ReturnCtxCell = ReturnCtxCell(UnsafeCell::new(KernelReturnCtx {
    rbx: 0,
    rbp: 0,
    r12: 0,
    r13: 0,
    r14: 0,
    r15: 0,
    rsp: 0,
    rip: 0,
}));

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UserExitReason {
    Exited(u64),
    KilledByException {
        vector: u8,
        error_code: u64,
        cr2: u64,
        rip: u64,
    },
}

struct ExitReasonCell(UnsafeCell<Option<UserExitReason>>);

// SAFETY: Accessed strictly with `IF = 0` before entering Ring 3 and after exiting Ring 3.
unsafe impl Sync for ExitReasonCell {}

static LAST_EXIT_REASON: ExitReasonCell = ExitReasonCell(UnsafeCell::new(None));
static USER_PROCESS_ACTIVE: AtomicBool = AtomicBool::new(false);
static SMAP_ENABLED: AtomicBool = AtomicBool::new(false);
static LAST_SYS_WRITE_ERR_COUNT: AtomicU64 = AtomicU64::new(0);

struct ScheduledExitsCell(UnsafeCell<[Option<UserExitReason>; 16]>);

// SAFETY: Accessed only on single-core BSP with `IF = 0` (`SYSCALL`/exception gate or `without_interrupts`).
unsafe impl Sync for ScheduledExitsCell {}

static SCHEDULED_USER_EXITS: ScheduledExitsCell = ScheduledExitsCell(UnsafeCell::new([None; 16]));

struct WriteTrace {
    active: bool,
    buf: [u8; 64],
    len: usize,
}

struct WriteTraceCell(UnsafeCell<WriteTrace>);

// SAFETY: Accessed strictly with `IF = 0` inside `handle_sys_write` or `cpu::without_interrupts`.
unsafe impl Sync for WriteTraceCell {}

static WRITE_TRACE: WriteTraceCell = WriteTraceCell(UnsafeCell::new(WriteTrace {
    active: false,
    buf: [0; 64],
    len: 0,
}));

/// Saved register frame pushed onto `kernel_rsp0` by `mahi_syscall_entry`.
/// Layout MUST match push/pop order in `mahi_syscall_entry` (16 qwords = 128 bytes).
#[repr(C)]
pub struct SyscallFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub rcx: u64,      // user RIP saved by SYSCALL
    pub r11: u64,      // user RFLAGS saved by SYSCALL
    pub user_rsp: u64, // user RSP saved via gs:[8]
}

// Audited Stage 4 assembly primitives:
// 1. `mahi_syscall_entry`: SWAPGS -> switch to per-thread kernel RSP0 -> Rust dispatch -> SYSRETQ.
// 2. `mahi_enter_user_mode` / `mahi_return_to_kernel_runner`: clean Ring 0 <-> Ring 3 transitions.
// 3. `mahi_uaccess_read_byte_*` / `mahi_uaccess_write_byte_*`: single-instruction STAC/CLAC
//    user-memory accessors paired with hardware #PF exception-table recovery in `arch/interrupts.rs`.
global_asm!(
    ".globl mahi_syscall_entry",
    "mahi_syscall_entry:",
    "    swapgs",
    "    mov gs:[8], rsp",
    "    mov rsp, gs:[0]",
    "    push qword ptr gs:[8]",
    "    push r11",
    "    push rcx",
    "    push rax",
    "    push rbx",
    "    push rdx",
    "    push rsi",
    "    push rdi",
    "    push rbp",
    "    push r8",
    "    push r9",
    "    push r10",
    "    push r12",
    "    push r13",
    "    push r14",
    "    push r15",
    // 16 qwords pushed (128 bytes) onto 16-byte-aligned `kernel_rsp0` -> RSP % 16 == 0 before `call`.
    "    mov rdi, rsp",
    "    cld",
    "    call {syscall_dispatch}",
    "    pop r15",
    "    pop r14",
    "    pop r13",
    "    pop r12",
    "    pop r10",
    "    pop r9",
    "    pop r8",
    "    pop rbp",
    "    pop rdi",
    "    pop rsi",
    "    pop rdx",
    "    pop rbx",
    "    pop rax",
    "    pop rcx",
    "    pop r11",
    "    pop rsp",
    "    swapgs",
    "    sysretq",

    ".globl mahi_enter_user_mode",
    "mahi_enter_user_mode:",
    "    mov [rdi + 0],  rbx",
    "    mov [rdi + 8],  rbp",
    "    mov [rdi + 16], r12",
    "    mov [rdi + 24], r13",
    "    mov [rdi + 32], r14",
    "    mov [rdi + 40], r15",
    "    mov [rdi + 48], rsp",
    "    lea rax, [rip + mahi_user_return_point]",
    "    mov [rdi + 56], rax",
    "    push r9",   // SS = USER_DATA (0x1B)
    "    push rdx",  // RSP = user_stack_top
    "    push rcx",  // RFLAGS = USER_DEFAULT (0x202)
    "    push r8",   // CS = USER_CODE (0x23)
    "    push rsi",  // RIP = entry_point
    "    mov ds, r9w",
    "    mov es, r9w",
    "    xor eax, eax",
    "    xor ebx, ebx",
    "    xor ecx, ecx",
    "    xor edx, edx",
    "    xor esi, esi",
    "    xor edi, edi",
    "    xor ebp, ebp",
    "    xor r8d, r8d",
    "    xor r9d, r9d",
    "    xor r10d, r10d",
    "    xor r11d, r11d",
    "    xor r12d, r12d",
    "    xor r13d, r13d",
    "    xor r14d, r14d",
    "    xor r15d, r15d",
    "    iretq",

    "mahi_user_return_point:",
    "    ret",

    ".globl mahi_return_to_kernel_runner",
    "mahi_return_to_kernel_runner:",
    "    mov ax, 0x10",
    "    mov ds, ax",
    "    mov es, ax",
    "    mov ss, ax",
    "    mov rbx, [rdi + 0]",
    "    mov rbp, [rdi + 8]",
    "    mov r12, [rdi + 16]",
    "    mov r13, [rdi + 24]",
    "    mov r14, [rdi + 32]",
    "    mov r15, [rdi + 40]",
    "    mov rsp, [rdi + 48]",
    "    jmp qword ptr [rdi + 56]",

    // Audited user-memory byte reader (SMAP-aware: STAC active for exactly one MOV instruction).
    // extern "sysv64" fn mahi_uaccess_read_byte_smap(user_ptr: u64, out: *mut u8) -> u64
    ".globl mahi_uaccess_read_byte_smap",
    ".globl mahi_uaccess_read_insn_smap",
    ".globl mahi_uaccess_read_fault_smap",
    "mahi_uaccess_read_byte_smap:",
    "    stac",
    "mahi_uaccess_read_insn_smap:",
    "    mov al, byte ptr [rdi]",
    "    clac",
    "    mov byte ptr [rsi], al",
    "    xor eax, eax",
    "    ret",
    "mahi_uaccess_read_fault_smap:",
    "    clac",
    "    mov eax, 1",
    "    ret",

    // Fallback reader when CPU lacks CR4.SMAP (avoids #UD on STAC/CLAC).
    ".globl mahi_uaccess_read_byte_nosmap",
    ".globl mahi_uaccess_read_insn_nosmap",
    ".globl mahi_uaccess_read_fault_nosmap",
    "mahi_uaccess_read_byte_nosmap:",
    "mahi_uaccess_read_insn_nosmap:",
    "    mov al, byte ptr [rdi]",
    "    mov byte ptr [rsi], al",
    "    xor eax, eax",
    "    ret",
    "mahi_uaccess_read_fault_nosmap:",
    "    mov eax, 1",
    "    ret",

    // Audited user-memory byte writer (SMAP-aware).
    // extern "sysv64" fn mahi_uaccess_write_byte_smap(user_ptr: u64, val: u8) -> u64
    ".globl mahi_uaccess_write_byte_smap",
    ".globl mahi_uaccess_write_insn_smap",
    ".globl mahi_uaccess_write_fault_smap",
    "mahi_uaccess_write_byte_smap:",
    "    stac",
    "mahi_uaccess_write_insn_smap:",
    "    mov byte ptr [rdi], sil",
    "    clac",
    "    xor eax, eax",
    "    ret",
    "mahi_uaccess_write_fault_smap:",
    "    clac",
    "    mov eax, 1",
    "    ret",

    ".globl mahi_uaccess_write_byte_nosmap",
    ".globl mahi_uaccess_write_insn_nosmap",
    ".globl mahi_uaccess_write_fault_nosmap",
    "mahi_uaccess_write_byte_nosmap:",
    "mahi_uaccess_write_insn_nosmap:",
    "    mov byte ptr [rdi], sil",
    "    xor eax, eax",
    "    ret",
    "mahi_uaccess_write_fault_nosmap:",
    "    mov eax, 1",
    "    ret",

    syscall_dispatch = sym mahi_syscall_dispatch,
);

extern "sysv64" {
    fn mahi_syscall_entry();
    fn mahi_enter_user_mode(
        ctx_out: *mut KernelReturnCtx,
        entry_rip: u64,
        user_rsp: u64,
        user_rflags: u64,
        user_cs: u64,
        user_ss: u64,
    );
    fn mahi_return_to_kernel_runner(ctx: *const KernelReturnCtx) -> !;
    fn mahi_uaccess_read_byte_smap(user_ptr: u64, out: *mut u8) -> u64;
    fn mahi_uaccess_read_byte_nosmap(user_ptr: u64, out: *mut u8) -> u64;
    fn mahi_uaccess_write_byte_smap(user_ptr: u64, val: u8) -> u64;
    fn mahi_uaccess_write_byte_nosmap(user_ptr: u64, val: u8) -> u64;
}

extern "C" {
    static mahi_uaccess_read_insn_smap: u8;
    static mahi_uaccess_read_fault_smap: u8;
    static mahi_uaccess_read_insn_nosmap: u8;
    static mahi_uaccess_read_fault_nosmap: u8;
    static mahi_uaccess_write_insn_smap: u8;
    static mahi_uaccess_write_fault_smap: u8;
    static mahi_uaccess_write_insn_nosmap: u8;
    static mahi_uaccess_write_fault_nosmap: u8;
}

/// Configure `IA32_EFER.SCE`, `IA32_STAR`, `IA32_LSTAR`, `IA32_FMASK`, and `IA32_KERNEL_GS_BASE`
/// for Ring 3 `SYSCALL`/`SYSRET` execution.
///
/// # Safety
/// Must be called on the BSP in Ring 0 with interrupts disabled (`IF = 0`) after GDT/TSS/IDT setup.
pub unsafe fn init_syscall() -> Result<u64, &'static str> {
    let star = encode_mahi_star();
    if !verify_star_selectors(star) {
        return Err("IA32_STAR selector verification failed");
    }

    let lstar = mahi_syscall_entry as *const () as usize as u64;
    let per_cpu_addr = PER_CPU_SYSCALL.0.get() as u64;
    let smap_on = (cpu::read_cr4() & CR4_SMAP) != 0;
    SMAP_ENABLED.store(smap_on, Ordering::Release);

    // SAFETY: Caller guarantees Ring 0 BSP with IF=0; all MSRs are architectural on x86_64.
    unsafe {
        let efer = cpu::read_msr(IA32_EFER_MSR);
        cpu::write_msr(IA32_EFER_MSR, efer | EFER_SCE);
        cpu::write_msr(IA32_STAR_MSR, star);
        cpu::write_msr(IA32_LSTAR_MSR, lstar);
        cpu::write_msr(IA32_FMASK_MSR, rflags::SYSCALL_FMASK);
        cpu::write_msr(IA32_GS_BASE_MSR, 0);
        cpu::write_msr(IA32_KERNEL_GS_BASE_MSR, per_cpu_addr);
    }

    Ok(star)
}

/// Check if a kernel `#PF` happened on one of our audited single-instruction `copy_from_user` /
/// `copy_to_user` accessors. If so, redirects `frame.rip` to the `CLAC` + error-return landing pad
/// and clears `RFLAGS.AC` in the saved frame.
pub fn try_recover_uaccess_fault(frame: &mut ExceptionFrame) -> bool {
    // SAFETY: Taking addresses of static linker symbols does not dereference them.
    let pairs: [(u64, u64); 4] = unsafe {
        [
            (
                &mahi_uaccess_read_insn_smap as *const u8 as u64,
                &mahi_uaccess_read_fault_smap as *const u8 as u64,
            ),
            (
                &mahi_uaccess_read_insn_nosmap as *const u8 as u64,
                &mahi_uaccess_read_fault_nosmap as *const u8 as u64,
            ),
            (
                &mahi_uaccess_write_insn_smap as *const u8 as u64,
                &mahi_uaccess_write_fault_smap as *const u8 as u64,
            ),
            (
                &mahi_uaccess_write_insn_nosmap as *const u8 as u64,
                &mahi_uaccess_write_fault_nosmap as *const u8 as u64,
            ),
        ]
    };

    for (fault_insn, recover_rip) in pairs {
        if frame.rip == fault_insn {
            frame.rip = recover_rip;
            frame.rflags &= !rflags::AC;
            return true;
        }
    }
    false
}

/// Copy `dst.len()` bytes from user virtual address `user_ptr` into kernel buffer `dst`.
///
/// Enforces:
/// 1. Strict canonical user-range validation (`validate_user_range`) rejecting NULL/kernel/wraparound.
/// 2. SMAP-safe single-instruction `STAC` -> read -> `CLAC` with hardware `#PF` recovery (`-EFAULT`).
pub fn copy_from_user(user_ptr: u64, dst: &mut [u8]) -> Result<(), i64> {
    let (base, len) = validate_user_range(user_ptr, dst.len())?;
    let smap = SMAP_ENABLED.load(Ordering::Acquire);

    for (i, slot) in dst.iter_mut().take(len).enumerate() {
        let mut byte = 0u8;
        let addr = base + i as u64;
        // SAFETY: `addr` was range-checked against `[USER_SPACE_MIN, USER_SPACE_MAX)`.
        // If unmapped/protected, the `#PF` handler redirects to `*_fault_*` which executes `CLAC`
        // and returns `1` (`EFAULT`) cleanly without crashing the kernel.
        let faulted = unsafe {
            if smap {
                mahi_uaccess_read_byte_smap(addr, &mut byte)
            } else {
                mahi_uaccess_read_byte_nosmap(addr, &mut byte)
            }
        };
        if faulted != 0 {
            return Err(errno::EFAULT);
        }
        *slot = byte;
    }
    Ok(())
}

/// Copy `src.len()` bytes from kernel buffer `src` into user virtual address `user_ptr`.
///
/// Enforces range validation + SMAP-safe `STAC`/`CLAC` + hardware `#PF` recovery (`-EFAULT`).
#[allow(dead_code)]
pub fn copy_to_user(user_ptr: u64, src: &[u8]) -> Result<(), i64> {
    let (base, len) = validate_user_range(user_ptr, src.len())?;
    let smap = SMAP_ENABLED.load(Ordering::Acquire);

    for (i, &byte) in src.iter().take(len).enumerate() {
        let addr = base + i as u64;
        // SAFETY: `addr` was range-checked; hardware `#PF` (unmapped or read-only user page)
        // recovers via `try_recover_uaccess_fault` -> `CLAC` -> returns `1` (`EFAULT`).
        let faulted = unsafe {
            if smap {
                mahi_uaccess_write_byte_smap(addr, byte)
            } else {
                mahi_uaccess_write_byte_nosmap(addr, byte)
            }
        };
        if faulted != 0 {
            return Err(errno::EFAULT);
        }
    }
    Ok(())
}

/// Returns true if a Ring 3 user process is currently executing under `run_user_elf64`.
#[inline]
pub fn is_user_process_active() -> bool {
    USER_PROCESS_ACTIVE.load(Ordering::Acquire)
}

/// Kill the currently active faulting Ring 3 process (called from `arch/interrupts.rs` when
/// `(frame.cs & 3) == 3`) and return control cleanly to `run_user_elf64` without crashing the kernel.
pub fn kill_faulting_user_process(vector: u8, error_code: u64, cr2: u64, rip: u64) -> ! {
    return_to_kernel_runner(
        UserExitReason::KilledByException {
            vector,
            error_code,
            cr2,
            rip,
        },
        false,
    )
}

fn return_to_kernel_runner(reason: UserExitReason, from_syscall: bool) -> ! {
    cpu::disable_interrupts();
    USER_PROCESS_ACTIVE.store(false, Ordering::Release);

    // SAFETY: `IF = 0` on BSP; single active user process exiting back to kernel runner.
    unsafe {
        *LAST_EXIT_REASON.0.get() = Some(reason);
        // Restore canonical kernel CR3 before returning to kernel runner.
        let k_cr3 = mm::kernel_pml4_phys();
        cpu::write_cr3(k_cr3);
        // If exiting from `mahi_syscall_entry`, undo its entry `swapgs` so invariant
        // `IA32_GS_BASE == 0, IA32_KERNEL_GS_BASE == &PER_CPU_SYSCALL` always holds outside syscalls.
        if from_syscall {
            let per_cpu_addr = PER_CPU_SYSCALL.0.get() as u64;
            cpu::write_msr(IA32_GS_BASE_MSR, 0);
            cpu::write_msr(IA32_KERNEL_GS_BASE_MSR, per_cpu_addr);
        }
        mahi_return_to_kernel_runner(KERNEL_RETURN_CTX.0.get() as *const KernelReturnCtx);
    }
}

/// Update `PerCpuSyscall.kernel_rsp0` (`gs:[0]`) during scheduler context switches.
#[inline]
pub fn set_current_kernel_rsp0(rsp0: u64) {
    cpu::without_interrupts(|| {
        // SAFETY: Single-core BSP with `IF = 0`; `PER_CPU_SYSCALL` is `'static`.
        unsafe {
            (*PER_CPU_SYSCALL.0.get()).kernel_rsp0 = rsp0;
        }
    });
}

/// Record a fatal Ring 3 exception for the currently scheduled user thread before `sched::on_thread_exit`.
pub fn record_scheduled_user_fault(vector: u8, error_code: u64, cr2: u64, rip: u64) {
    if let Some(tcb) = sched::current_thread_info() {
        if tcb.id.0 < 16 {
            // SAFETY: Invoked inside Interrupt Gate with `IF = 0` on BSP.
            unsafe {
                (*SCHEDULED_USER_EXITS.0.get())[tcb.id.0] =
                    Some(UserExitReason::KilledByException {
                        vector,
                        error_code,
                        cr2,
                        rip,
                    });
            }
        }
    }
}

fn take_scheduled_user_exit(tid: usize) -> Option<UserExitReason> {
    if tid >= 16 {
        return None;
    }
    cpu::without_interrupts(|| {
        // SAFETY: Single-core BSP with `IF = 0`.
        unsafe { (*SCHEDULED_USER_EXITS.0.get())[tid].take() }
    })
}

fn reset_write_trace(active: bool) {
    cpu::without_interrupts(|| {
        // SAFETY: Single-core BSP with `IF = 0`.
        unsafe {
            let t = &mut *WRITE_TRACE.0.get();
            t.active = active;
            t.len = 0;
            t.buf = [0; 64];
        }
    });
}

fn snapshot_write_trace() -> ([u8; 64], usize) {
    cpu::without_interrupts(|| {
        // SAFETY: Single-core BSP with `IF = 0`.
        unsafe {
            let t = &*WRITE_TRACE.0.get();
            (t.buf, t.len)
        }
    })
}

fn exit_active_user_from_syscall(reason: UserExitReason) -> ! {
    if USER_PROCESS_ACTIVE.load(Ordering::Acquire) {
        return_to_kernel_runner(reason, true);
    }

    // Scheduled Ring 3 user thread exiting via `SYSCALL` (`IF = 0` via `IA32_FMASK`).
    if let Some(tcb) = sched::current_thread_info() {
        if tcb.id.0 < 16 {
            // SAFETY: Single-core BSP with `IF = 0`.
            unsafe {
                (*SCHEDULED_USER_EXITS.0.get())[tcb.id.0] = Some(reason);
            }
        }
    }

    // Undo `mahi_syscall_entry`'s entry `swapgs` before invoking `int 0x82` (`THREAD_EXIT`)
    // so `IA32_GS_BASE == 0` and `IA32_KERNEL_GS_BASE == &PER_CPU_SYSCALL` remains invariant.
    // SAFETY: Running in Ring 0 with `IF = 0` on BSP; MSRs are architectural on x86_64.
    unsafe {
        let per_cpu_addr = PER_CPU_SYSCALL.0.get() as u64;
        cpu::write_msr(IA32_GS_BASE_MSR, 0);
        cpu::write_msr(IA32_KERNEL_GS_BASE_MSR, per_cpu_addr);
    }
    sched::exit_current_thread()
}

/// Rust syscall dispatcher invoked by `mahi_syscall_entry` (`IF = 0`, `AC = 0`, `DF = 0`).
extern "sysv64" fn mahi_syscall_dispatch(frame_ptr: *mut SyscallFrame) {
    // SAFETY: `mahi_syscall_entry` constructed a valid, aligned `SyscallFrame` on `kernel_rsp0`.
    let frame = unsafe { &mut *frame_ptr };

    // Defense against non-canonical SYSRETQ `#GP` in Ring 0 (CVE-2012-0217).
    if !is_valid_user_return_rip(frame.rcx) {
        exit_active_user_from_syscall(UserExitReason::KilledByException {
            vector: 13,
            error_code: 0,
            cr2: 0,
            rip: frame.rcx,
        });
    }
    frame.r11 = sanitize_user_rflags(frame.r11);

    let result: i64 = match frame.rax {
        nr::SYS_WRITE => handle_sys_write(frame.rdi, frame.rsi, frame.rdx),
        nr::SYS_EXIT => {
            let code = frame.rdi;
            exit_active_user_from_syscall(UserExitReason::Exited(code));
        }
        _ => errno::ENOSYS,
    };

    if result < 0 {
        LAST_SYS_WRITE_ERR_COUNT.fetch_add(1, Ordering::AcqRel);
    }
    frame.rax = result as u64;
}

fn handle_sys_write(fd: u64, buf_ptr: u64, len: u64) -> i64 {
    let (_valid_fd, valid_ptr, valid_len) = match validate_sys_write_args(fd, buf_ptr, len) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if valid_len == 0 {
        return 0;
    }

    let mut chunk = [0u8; 256];
    let mut written = 0usize;
    while written < valid_len {
        let take = (valid_len - written).min(chunk.len());
        if let Err(e) = copy_from_user(valid_ptr + written as u64, &mut chunk[..take]) {
            return e;
        }
        serial::write_bytes(&chunk[..take]);
        // Record short single-tag Ring 3 writes when Stage 5 preemption trace capture is active.
        // SAFETY: `IF = 0` inside `mahi_syscall_dispatch` on BSP.
        unsafe {
            let trace = &mut *WRITE_TRACE.0.get();
            if trace.active {
                for &b in &chunk[..take] {
                    if trace.len < trace.buf.len() {
                        trace.buf[trace.len] = b;
                        trace.len += 1;
                    }
                }
            }
        }
        written += take;
    }
    written as i64
}

/// Load a static ELF64 image into its own per-process `CR3` and dedicated guarded Ring-0 `RSP0`
/// stack, execute it in Ring 3, reclaim ALL per-process user frames, page tables, and `RSP0`
/// kernel stack frames on `sys_exit` or fault-kill, and return `(exit_reason, cr3, reclaimed_frames)`.
pub fn run_user_elf64_reclaimed(
    elf_bytes: &[u8],
) -> Result<(UserExitReason, u64, usize), &'static str> {
    let loaded = mm::load_user_elf64_image(elf_bytes).map_err(|_| "ELF64 load failed")?;
    let proc_kstack = match mm::alloc_guarded_thread_stack(4) {
        Ok(s) => s,
        Err(_) => {
            let _ = mm::destroy_user_address_space(loaded.pml4_phys);
            return Err("failed to allocate per-process RSP0 kernel stack");
        }
    };
    let proc_rsp0 = proc_kstack.usable_end_va & !0xFu64;

    // SAFETY: Configuring TSS.RSP0, PerCpuSyscall.kernel_rsp0, and switching CR3 under IF=0.
    unsafe {
        cpu::disable_interrupts();
        if !interrupts::set_tss_rsp0(proc_rsp0) {
            let _ = mm::free_guarded_thread_stack(proc_kstack);
            let _ = mm::destroy_user_address_space(loaded.pml4_phys);
            return Err("failed to set TSS.RSP0");
        }
        (*PER_CPU_SYSCALL.0.get()).kernel_rsp0 = proc_rsp0;
        (*PER_CPU_SYSCALL.0.get()).user_rsp_scratch = 0;
        *LAST_EXIT_REASON.0.get() = None;
        USER_PROCESS_ACTIVE.store(true, Ordering::Release);

        cpu::write_cr3(loaded.pml4_phys);
        mahi_enter_user_mode(
            KERNEL_RETURN_CTX.0.get(),
            loaded.entry_point,
            loaded.user_stack_top,
            rflags::USER_DEFAULT,
            selectors::USER_CODE.raw() as u64,
            selectors::USER_DATA.raw() as u64,
        );
    }

    // SAFETY: `mahi_return_to_kernel_runner` restored kernel CR3, bootstrap RSP, and IF=0.
    let reason = unsafe { (*LAST_EXIT_REASON.0.get()).take() }
        .ok_or("user process returned without exit reason")?;

    // Stage 5: Reclaim all user leaf + user page-table frames and the per-process RSP0 stack.
    let user_reclaimed = mm::destroy_user_address_space(loaded.pml4_phys)
        .map_err(|_| "failed to reclaim user address space")?;
    let kstack_reclaimed = mm::free_guarded_thread_stack(proc_kstack)
        .map_err(|_| "failed to reclaim per-process RSP0 stack")?;

    Ok((
        reason,
        loaded.pml4_phys,
        user_reclaimed.total() + kstack_reclaimed,
    ))
}

/// Convenience wrapper returning `(UserExitReason, process_cr3)` after full reclamation.
pub fn run_user_elf64(elf_bytes: &[u8]) -> Result<(UserExitReason, u64), &'static str> {
    let (reason, cr3, _reclaimed) = run_user_elf64_reclaimed(elf_bytes)?;
    Ok((reason, cr3))
}

/// Emit `mov eax, imm32`
fn emit_mov_eax_imm32(code: &mut Vec<u8>, imm: u32) {
    code.push(0xB8);
    code.extend_from_slice(&imm.to_le_bytes());
}

/// Emit `mov edi, imm32`
fn emit_mov_edi_imm32(code: &mut Vec<u8>, imm: u32) {
    code.push(0xBF);
    code.extend_from_slice(&imm.to_le_bytes());
}

/// Emit `movabs rsi, imm64`
fn emit_mov_rsi_imm64(code: &mut Vec<u8>, imm: u64) {
    code.extend_from_slice(&[0x48, 0xBE]);
    code.extend_from_slice(&imm.to_le_bytes());
}

/// Emit `mov edx, imm32`
fn emit_mov_edx_imm32(code: &mut Vec<u8>, imm: u32) {
    code.push(0xBA);
    code.extend_from_slice(&imm.to_le_bytes());
}

/// Emit `syscall`
fn emit_syscall(code: &mut Vec<u8>) {
    code.extend_from_slice(&[0x0F, 0x05]);
}

/// Execute all Stage 4 Ring 3, SYSCALL/SYSRET, ELF64, per-process CR3, and SMAP hardware checks.
pub fn run_stage4_selftests() -> Result<(), &'static str> {
    let kernel_cr3 = mm::kernel_pml4_phys();

    // 1. Initialize SYSCALL/SYSRET MSRs (`IA32_EFER.SCE`, `IA32_STAR`, `IA32_LSTAR`, `IA32_FMASK`, `IA32_KERNEL_GS_BASE`).
    // SAFETY: BSP with IF=0 after Stage 1-3 setup.
    let star = unsafe { init_syscall()? };
    serial_println!(
        "[mahi] Stage 4 SYSCALL/SYSRET active (STAR={:#018x}, FMASK={:#x}, SWAPGS=on, SMAP={})",
        star,
        rflags::SYSCALL_FMASK,
        SMAP_ENABLED.load(Ordering::Acquire)
    );

    // 2. Build ELF64 User Program #1 (`sys_write` to COM1 + `sys_exit(0)`).
    let code_va = USER_DEFAULT_CODE_BASE;
    let rodata_va = USER_DEFAULT_CODE_BASE + PAGE_SIZE;
    let hello_msg = b"[mahi-user] Hello from Ring 3 via SYSCALL!\n";

    let mut prog1_code = Vec::new();
    emit_mov_eax_imm32(&mut prog1_code, nr::SYS_WRITE as u32);
    emit_mov_edi_imm32(&mut prog1_code, 1); // stdout
    emit_mov_rsi_imm64(&mut prog1_code, rodata_va);
    emit_mov_edx_imm32(&mut prog1_code, hello_msg.len() as u32);
    emit_syscall(&mut prog1_code);
    // Check `rax == hello_msg.len()`: `mov edi, 0; cmp rax, imm32; je +5; mov edi, 1`
    emit_mov_edi_imm32(&mut prog1_code, 0);
    prog1_code.extend_from_slice(&[0x48, 0x3D]);
    prog1_code.extend_from_slice(&(hello_msg.len() as u32).to_le_bytes());
    prog1_code.extend_from_slice(&[0x74, 0x05]);
    emit_mov_edi_imm32(&mut prog1_code, 1);
    emit_mov_eax_imm32(&mut prog1_code, nr::SYS_EXIT as u32);
    emit_syscall(&mut prog1_code);
    prog1_code.extend_from_slice(&[0x0F, 0x0B]); // ud2

    let mut elf1_buf = [0u8; 512];
    let elf1_len = encode_static_elf64(&mut elf1_buf, code_va, &prog1_code, rodata_va, hello_msg)
        .ok_or("failed to build ELF64 #1")?;

    // 2a. Hardware SMAP Enforcement Test:
    // Load ELF64 #1 into its own CR3, activate that CR3 in Ring 0 with CR4.SMAP=1 & RFLAGS.AC=0,
    // verify an unguarded Ring 0 read of `rodata_va` triggers a hardware SMAP #PF (P=1, W=0, U/S=0),
    // and verify audited `copy_from_user` (STAC..CLAC) succeeds on the exact same address!
    if SMAP_ENABLED.load(Ordering::Acquire) {
        let smap_probe_img = mm::load_user_elf64_image(&elf1_buf[..elf1_len])
            .map_err(|_| "SMAP probe ELF64 load failed")?;
        // SAFETY: `smap_probe_img.pml4_phys` shares all supervisor kernel mappings; IF=0 on BSP.
        let (smap_fault, copy_ok) = unsafe {
            cpu::write_cr3(smap_probe_img.pml4_phys);
            let fault = interrupts::probe_expected_page_fault_read(rodata_va);
            let mut verify_buf = [0u8; 11];
            let copied = copy_from_user(rodata_va, &mut verify_buf).is_ok()
                && &verify_buf == b"[mahi-user]";
            cpu::write_cr3(kernel_cr3);
            (fault, copied)
        };
        let _ = mm::destroy_user_address_space(smap_probe_img.pml4_phys);
        let Some((cr2, err_code)) = smap_fault else {
            return Err("SMAP violation did not fault on direct Ring-0 read of user page");
        };
        let pf = PageFaultError::decode(err_code);
        if cr2 != rodata_va || !pf.present || pf.write || pf.user || !copy_ok {
            return Err("SMAP #PF attributes or copy_from_user verification failed");
        }
        serial_println!(
            "[mahi] Stage 4 SMAP violation caught (CR2={:#x}, P={}, W={}, U/S={}, copy_from_user=ok)",
            cr2,
            pf.present,
            pf.write,
            pf.user
        );
    } else {
        return Err("CPU does not have CR4.SMAP active");
    }

    // 2b. Run ELF64 User Program #1 in Ring 3 (`sys_write` + `sys_exit(0)`).
    let (exit1, cr3_1) = run_user_elf64(&elf1_buf[..elf1_len])?;
    if exit1 != UserExitReason::Exited(0) || cr3_1 == kernel_cr3 {
        return Err("Ring 3 Program #1 failed or did not use distinct CR3");
    }
    serial_println!(
        "[mahi] Stage 4 Ring 3 sys_write+sys_exit verified (CR3={:#x} != kernel={:#x}, exit=0)",
        cr3_1,
        kernel_cr3
    );

    // 3. Build & run ELF64 User Program #2 (Ring 3 NULL pointer dereference -> killed cleanly).
    let prog2_code: [u8; 17] = [
        0x31, 0xC0, // xor eax, eax
        0x48, 0x8B, 0x00, // mov rax, [rax]  -> Ring-3 #PF at CR2=0x0
        0xBF, 0x63, 0x00, 0x00, 0x00, // mov edi, 99
        0xB8, 0x3C, 0x00, 0x00, 0x00, // mov eax, 60
        0x0F, 0x05, // syscall
    ];
    let mut elf2_buf = [0u8; 512];
    let elf2_len = encode_static_elf64(&mut elf2_buf, code_va, &prog2_code, 0, &[])
        .ok_or("failed to build ELF64 #2")?;

    let (exit2, cr3_2) = run_user_elf64(&elf2_buf[..elf2_len])?;
    match exit2 {
        UserExitReason::KilledByException {
            vector: 14,
            error_code,
            cr2: 0,
            rip,
        } => {
            let pf = PageFaultError::decode(error_code);
            if pf.present || !pf.user || cr3_2 == kernel_cr3 {
                return Err("Ring 3 null-deref fault attributes or CR3 isolation invalid");
            }
            serial_println!(
                "[mahi] Stage 4 Ring 3 null-deref killed without crashing kernel (vec=14, CR2=0x0, U/S={}, RIP={:#x}, CR3={:#x})",
                pf.user,
                rip,
                cr3_2
            );
        }
        _ => return Err("Ring 3 Program #2 did not fault with #PF CR2=0x0"),
    }

    // 4. Build & run ELF64 User Program #3 (bad pointers & bad fd to `sys_write` -> negative errnos).
    let mut prog3_code = Vec::new();
    let mut jne_patch_positions = Vec::new();

    emit_mov_eax_imm32(&mut prog3_code, nr::SYS_WRITE as u32);
    emit_mov_edi_imm32(&mut prog3_code, 1);
    emit_mov_rsi_imm64(&mut prog3_code, 0xFFFF_A000_0000_1000);
    emit_mov_edx_imm32(&mut prog3_code, 16);
    emit_syscall(&mut prog3_code);
    prog3_code.extend_from_slice(&[0x48, 0x83, 0xF8, (-14i8) as u8]);
    prog3_code.extend_from_slice(&[0x75, 0x00]);
    jne_patch_positions.push(prog3_code.len() - 1);

    emit_mov_eax_imm32(&mut prog3_code, nr::SYS_WRITE as u32);
    emit_mov_edi_imm32(&mut prog3_code, 1);
    emit_mov_rsi_imm64(&mut prog3_code, 0x0000_0080_DEAD_0000);
    emit_mov_edx_imm32(&mut prog3_code, 16);
    emit_syscall(&mut prog3_code);
    prog3_code.extend_from_slice(&[0x48, 0x83, 0xF8, (-14i8) as u8]);
    prog3_code.extend_from_slice(&[0x75, 0x00]);
    jne_patch_positions.push(prog3_code.len() - 1);

    emit_mov_eax_imm32(&mut prog3_code, nr::SYS_WRITE as u32);
    emit_mov_edi_imm32(&mut prog3_code, 99);
    emit_mov_rsi_imm64(&mut prog3_code, rodata_va);
    emit_mov_edx_imm32(&mut prog3_code, 4);
    emit_syscall(&mut prog3_code);
    prog3_code.extend_from_slice(&[0x48, 0x83, 0xF8, (-9i8) as u8]);
    prog3_code.extend_from_slice(&[0x75, 0x00]);
    jne_patch_positions.push(prog3_code.len() - 1);

    emit_mov_edi_imm32(&mut prog3_code, 0);
    emit_mov_eax_imm32(&mut prog3_code, nr::SYS_EXIT as u32);
    emit_syscall(&mut prog3_code);

    let fail_offset = prog3_code.len();
    emit_mov_edi_imm32(&mut prog3_code, 1);
    emit_mov_eax_imm32(&mut prog3_code, nr::SYS_EXIT as u32);
    emit_syscall(&mut prog3_code);

    for patch_idx in jne_patch_positions {
        let rel = (fail_offset - (patch_idx + 1)) as u8;
        prog3_code[patch_idx] = rel;
    }

    let mut elf3_buf = [0u8; 512];
    let elf3_len = encode_static_elf64(&mut elf3_buf, code_va, &prog3_code, rodata_va, b"test")
        .ok_or("failed to build ELF64 #3")?;

    let err_before = LAST_SYS_WRITE_ERR_COUNT.load(Ordering::Acquire);
    let (exit3, cr3_3) = run_user_elf64(&elf3_buf[..elf3_len])?;
    let err_delta = LAST_SYS_WRITE_ERR_COUNT.load(Ordering::Acquire) - err_before;
    if exit3 != UserExitReason::Exited(0) || err_delta != 3 || cr3_3 == kernel_cr3 {
        return Err("Ring 3 bad-pointer syscall validation did not return expected error codes");
    }
    serial_println!(
        "[mahi] Stage 4 bad-pointer syscalls rejected with error codes (kernel_ptr=-14, unmapped_user_ptr=-14, bad_fd=-9, errors={}, CR3={:#x})",
        err_delta,
        cr3_3
    );

    Ok(())
}

/// Execute Stage 5 verification:
/// 1. Legacy-free VirtIO 1.x PCI block driver (`0x1AF4:0x1042`, polled, RO) + POSIX `ustar` rootfs
///    loading real static ELF64 user binaries from disk (`bin/hello.elf`, `bin/null_deref.elf`,
///    `bin/bad_syscalls.elf`, `bin/preempt_a.elf`, `bin/preempt_b.elf`).
/// 2. Frame & page-table reclamation self-test: spawn/exit and spawn/fault-kill `N=8` disk-loaded
///    processes in a loop and assert exact free-frame count returns to baseline.
/// 3. Ring 3 preemptive round-robin scheduling: two disk-loaded Ring 3 processes (`preempt_a` &
///    `preempt_b`) with distinct `CR3`s and `TSS.RSP0`s interleaving output under LAPIC timer IRQs,
///    followed by full frame & page-table reclamation.
pub fn run_stage5_selftests() -> Result<(), &'static str> {
    let kernel_cr3 = mm::kernel_pml4_phys();

    // 1. Probe legacy-free VirtIO 1.x block device and mount POSIX ustar rootfs.
    let mut blk = VirtioBlkDevice::probe_and_init()?;
    let pci = blk.pci;
    let cap_sectors = blk.capacity_sectors;
    let is_ro = blk.read_only;
    let q_size = blk.queue_size;
    let sectors_to_read = (cap_sectors as usize).min(128); // up to 64 KiB rootfs tar
    if sectors_to_read == 0 {
        return Err("VirtIO block device reported 0 sectors");
    }
    let rootfs_bytes = blk.read_sectors_vec(0, sectors_to_read)?;
    blk.shutdown_and_reclaim()?;

    let file_count = tar::count_regular_files(&rootfs_bytes)
        .map_err(|_| "VirtIO rootfs is not a valid POSIX ustar archive")?;
    let hello_elf = tar::find_file(&rootfs_bytes, "bin/hello.elf")
        .map_err(|_| "bin/hello.elf missing from ustar rootfs")?;
    let null_elf = tar::find_file(&rootfs_bytes, "bin/null_deref.elf")
        .map_err(|_| "bin/null_deref.elf missing from ustar rootfs")?;
    let bad_sys_elf = tar::find_file(&rootfs_bytes, "bin/bad_syscalls.elf")
        .map_err(|_| "bin/bad_syscalls.elf missing from ustar rootfs")?;
    let preempt_a_elf = tar::find_file(&rootfs_bytes, "bin/preempt_a.elf")
        .map_err(|_| "bin/preempt_a.elf missing from ustar rootfs")?;
    let preempt_b_elf = tar::find_file(&rootfs_bytes, "bin/preempt_b.elf")
        .map_err(|_| "bin/preempt_b.elf missing from ustar rootfs")?;

    serial_println!(
        "[mahi] Stage 5 VirtIO-blk+ustar rootfs mounted (pci={:02x}:{:02x}.{}, sectors={}, ro={}, vq={}, files={}, loaded=5 ELFs)",
        pci.bus,
        pci.dev,
        pci.func,
        cap_sectors,
        is_ro,
        q_size,
        file_count
    );

    // Verify disk-loaded `bin/bad_syscalls.elf` executes and passes from VirtIO disk.
    let (bad_res, _) = run_user_elf64(bad_sys_elf)?;
    if bad_res != UserExitReason::Exited(0) {
        return Err("disk-loaded bin/bad_syscalls.elf failed");
    }

    // 2. Frame & page-table reclamation self-test: warm up 2 reusable RSP0 stack VA slots so
    //    their shared kernel PT entries exist before taking the exact baseline.
    let warm1 = mm::alloc_guarded_thread_stack(4).map_err(|_| "warm stack 1 failed")?;
    let warm2 = mm::alloc_guarded_thread_stack(4).map_err(|_| "warm stack 2 failed")?;
    mm::free_guarded_thread_stack(warm2).map_err(|_| "free warm stack 2 failed")?;
    mm::free_guarded_thread_stack(warm1).map_err(|_| "free warm stack 1 failed")?;

    let baseline_frames = mm::free_frame_count();

    // Verify frame count drops while a loaded process is alive, then returns to baseline on destroy.
    let live_probe = mm::load_user_elf64_image(hello_elf).map_err(|_| "live probe load failed")?;
    let during_live = mm::free_frame_count();
    if during_live >= baseline_frames {
        return Err("frame count did not drop when user address space was allocated");
    }
    let _ = mm::destroy_user_address_space(live_probe.pml4_phys)
        .map_err(|_| "live probe destroy failed")?;
    if mm::free_frame_count() != baseline_frames {
        return Err("frame count did not return to baseline after live probe destroy");
    }

    // Run 8 alternating cycles: 4 normal `sys_exit(0)` (`bin/hello.elf`) + 4 fault-kills (`bin/null_deref.elf`).
    let mut reclaimed_total = 0usize;
    for cycle in 0..8usize {
        if cycle % 2 == 0 {
            let (reason, _cr3, reclaimed) = run_user_elf64_reclaimed(hello_elf)?;
            if reason != UserExitReason::Exited(0) {
                return Err("Stage 5 disk bin/hello.elf did not exit(0)");
            }
            reclaimed_total += reclaimed;
        } else {
            let (reason, _cr3, reclaimed) = run_user_elf64_reclaimed(null_elf)?;
            if !matches!(
                reason,
                UserExitReason::KilledByException {
                    vector: 14,
                    cr2: 0,
                    ..
                }
            ) {
                return Err("Stage 5 disk bin/null_deref.elf did not fault-kill with #PF CR2=0");
            }
            reclaimed_total += reclaimed;
        }
        let now = mm::free_frame_count();
        if now != baseline_frames {
            serial_println!(
                "[mahi] ERROR: frame leak at cycle {} (baseline={}, now={})",
                cycle,
                baseline_frames,
                now
            );
            return Err("frame count failed to return to baseline after process exit/kill");
        }
    }

    let after_cycles = mm::free_frame_count();
    serial_println!(
        "[mahi] Stage 5 frame reclamation verified (cycles=8, baseline_frames={}, final_frames={}, reclaimed_total={})",
        baseline_frames,
        after_cycles,
        reclaimed_total
    );

    // 3. Ring 3 preemptive round-robin scheduling: two disk-loaded Ring 3 processes (`preempt_a`
    //    and `preempt_b`) executing concurrently under LAPIC timer preemption with per-thread CR3
    //    and TSS.RSP0 switching.
    let preempt_baseline = mm::free_frame_count();
    let img_a = mm::load_user_elf64_image(preempt_a_elf).map_err(|_| "load preempt_a.elf failed")?;
    let img_b = mm::load_user_elf64_image(preempt_b_elf).map_err(|_| "load preempt_b.elf failed")?;
    if img_a.pml4_phys == img_b.pml4_phys
        || img_a.pml4_phys == kernel_cr3
        || img_b.pml4_phys == kernel_cr3
    {
        return Err("Ring 3 preemptive processes do not have distinct CR3 address spaces");
    }

    let (tid_a, kstack_a) = sched::spawn_user_thread(&img_a)?;
    let (tid_b, kstack_b) = sched::spawn_user_thread(&img_b)?;

    let switches_before = sched::stats().preemptive_switches;
    reset_write_trace(true);
    serial::write_bytes(b"[mahi-r3-preempt] ");

    sched::set_preemption_enabled(true);
    // SAFETY: LAPIC timer IRQ 0x20 is configured, both Ring 3 threads have valid CR3 + RSP0.
    unsafe {
        cpu::enable_interrupts();
    }
    let mut guard = 0u64;
    while !sched::all_workers_exited() {
        cpu::halt_once();
        guard += 1;
        if guard > 50_000 {
            cpu::disable_interrupts();
            sched::set_preemption_enabled(false);
            return Err("timed out waiting for Ring 3 preemptive processes to exit");
        }
    }
    cpu::disable_interrupts();
    sched::set_preemption_enabled(false);
    serial::write_bytes(b"\n");

    let switches_delta = sched::stats().preemptive_switches - switches_before;
    let (trace_buf, trace_len) = snapshot_write_trace();
    reset_write_trace(false);

    let exit_a = take_scheduled_user_exit(tid_a.0);
    let exit_b = take_scheduled_user_exit(tid_b.0);

    // Reclaim BOTH user address spaces and BOTH kernel RSP0 stacks now that bootstrap is active.
    let _ = mm::destroy_user_address_space(img_a.pml4_phys)
        .map_err(|_| "failed to reclaim preempt_a CR3")?;
    let _ = mm::destroy_user_address_space(img_b.pml4_phys)
        .map_err(|_| "failed to reclaim preempt_b CR3")?;
    let _ = mm::free_guarded_thread_stack(kstack_a)
        .map_err(|_| "failed to reclaim preempt_a RSP0")?;
    let _ = mm::free_guarded_thread_stack(kstack_b)
        .map_err(|_| "failed to reclaim preempt_b RSP0")?;

    let final_preempt_frames = mm::free_frame_count();
    let reclaimed_ok = final_preempt_frames == preempt_baseline;

    let mut writes_a = 0usize;
    let mut writes_b = 0usize;
    let mut interleaves = 0usize;
    let mut prev = 0u8;
    for &b in &trace_buf[..trace_len] {
        if b == b'A' {
            writes_a += 1;
        } else if b == b'B' {
            writes_b += 1;
        }
        if prev != 0 && prev != b && (b == b'A' || b == b'B') {
            interleaves += 1;
        }
        if b == b'A' || b == b'B' {
            prev = b;
        }
    }

    if exit_a != Some(UserExitReason::Exited(0))
        || exit_b != Some(UserExitReason::Exited(0))
        || writes_a != 6
        || writes_b != 6
        || interleaves < 2
        || switches_delta < 2
        || !reclaimed_ok
    {
        serial_println!(
            "[mahi] ERROR: Stage 5 Ring 3 preemption failed (exit_a={:?}, exit_b={:?}, a={}, b={}, interleaves={}, switches={}, frames={} vs {})",
            exit_a,
            exit_b,
            writes_a,
            writes_b,
            interleaves,
            switches_delta,
            final_preempt_frames,
            preempt_baseline
        );
        return Err("Stage 5 Ring 3 preemptive scheduling assertion failed");
    }

    let trace_str = core::str::from_utf8(&trace_buf[..trace_len]).unwrap_or("?");
    serial_println!(
        "[mahi] Stage 5 Ring 3 preemptive scheduling verified (cr3_a={:#x}, cr3_b={:#x}, writes_a={}, writes_b={}, interleaves={}, preempt_switches={}, trace={}, reclaimed_ok={})",
        img_a.pml4_phys,
        img_b.pml4_phys,
        writes_a,
        writes_b,
        interleaves,
        switches_delta,
        trace_str,
        reclaimed_ok
    );

    Ok(())
}
