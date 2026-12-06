//! Stage 1 GDT, TSS (IST1 double-fault stack), and 256-entry IDT setup + exception stubs.
//!
//! Primary references:
//! - Intel SDM Vol. 3A Section 3.5.1 (GDT), Section 6.14 (64-bit IDT & Stack Alignment),
//!   Table 6-1 (Exceptions with/without hardware error codes), Section 8.7 (64-bit TSS).

use core::arch::{asm, global_asm};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use mahi_arch::apic::vectors as apic_vec;
use mahi_arch::gdt::{selectors, GdtTable, Tss64};
use mahi_arch::idt::{exception_name, GateType, IdtTable};
use mahi_arch::paging::PageFaultError;

use crate::arch::{apic, cpu, qemu_exit};
use crate::{sched, serial_println, user};

/// Single-threaded boot-time static cell initialized once on the BSP with interrupts disabled.
#[repr(transparent)]
struct BootCell<T>(UnsafeCell<T>);

// SAFETY: Accessed mutably only once during single-core Stage 1 initialization while IF=0.
unsafe impl<T> Sync for BootCell<T> {}

impl<T> BootCell<T> {
    const fn new(val: T) -> Self {
        Self(UnsafeCell::new(val))
    }

    fn get(&self) -> *mut T {
        self.0.get()
    }
}

/// Dedicated 16 KiB, 16-byte-aligned Double Fault (#DF, vector 8) IST1 stack.
#[repr(C, align(16))]
struct Stack16K([u8; 16 * 1024]);

static DOUBLE_FAULT_STACK: BootCell<Stack16K> = BootCell::new(Stack16K([0; 16 * 1024]));
static TSS: BootCell<Tss64> = BootCell::new(Tss64::new());
static GDT: BootCell<GdtTable> = BootCell::new(GdtTable::new());
static IDT: BootCell<IdtTable> = BootCell::new(IdtTable::new());

static TABLES_LOADED: AtomicBool = AtomicBool::new(false);
static BREAKPOINT_HITS: AtomicU64 = AtomicU64::new(0);

// Controlled single-shot #PF selftest probe state (only armed during Stage 2 self-tests).
static PF_PROBE_ARMED: AtomicBool = AtomicBool::new(false);
static PF_PROBE_EXPECTED_CR2: AtomicU64 = AtomicU64::new(0);
static PF_PROBE_RECOVER_RIP: AtomicU64 = AtomicU64::new(0);
static PF_PROBE_CAUGHT: AtomicBool = AtomicBool::new(false);
static PF_PROBE_ACTUAL_CR2: AtomicU64 = AtomicU64::new(0);
static PF_PROBE_ERROR_CODE: AtomicU64 = AtomicU64::new(0);

/// Saved CPU register state pushed by `mahi_common_isr_stub` and hardware interrupt entry.
///
/// Layout MUST stay synchronized with `mahi_common_isr_stub` below.
#[repr(C)]
pub struct ExceptionFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error_code: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

// Minimal assembly entry trampolines for vectors 0..=31 plus a catch-all stub for 32..=255.
// Error-code vs. no-error-code classification strictly follows Intel SDM Vol. 3A Table 6-1.
global_asm!(
    ".macro ISR_NOERR vec",
    "mahi_isr_\\vec:",
    "    push 0",
    "    push \\vec",
    "    jmp mahi_common_isr_stub",
    ".endm",

    ".macro ISR_ERR vec",
    "mahi_isr_\\vec:",
    "    push \\vec",
    "    jmp mahi_common_isr_stub",
    ".endm",

    "ISR_NOERR 0",
    "ISR_NOERR 1",
    "ISR_NOERR 2",
    "ISR_NOERR 3",
    "ISR_NOERR 4",
    "ISR_NOERR 5",
    "ISR_NOERR 6",
    "ISR_NOERR 7",
    "ISR_ERR   8",
    "ISR_NOERR 9",
    "ISR_ERR   10",
    "ISR_ERR   11",
    "ISR_ERR   12",
    "ISR_ERR   13",
    "ISR_ERR   14",
    "ISR_NOERR 15",
    "ISR_NOERR 16",
    "ISR_ERR   17",
    "ISR_NOERR 18",
    "ISR_NOERR 19",
    "ISR_NOERR 20",
    "ISR_ERR   21",
    "ISR_NOERR 22",
    "ISR_NOERR 23",
    "ISR_NOERR 24",
    "ISR_NOERR 25",
    "ISR_NOERR 26",
    "ISR_NOERR 27",
    "ISR_NOERR 28",
    "ISR_ERR   29",
    "ISR_ERR   30",
    "ISR_NOERR 31",
    // Stage 3 hardware & scheduler vectors:
    "ISR_NOERR 32",  // 0x20: LAPIC Periodic Timer IRQ
    "ISR_NOERR 129", // 0x81: Cooperative yield_now()
    "ISR_NOERR 130", // 0x82: Kernel thread exit
    "ISR_NOERR 255", // 0xFF: LAPIC Spurious Interrupt Vector

    "mahi_isr_default:",
    "    push 0",
    "    push 254",
    "    jmp mahi_common_isr_stub",

    "mahi_common_isr_stub:",
    "    push rax",
    "    push rbx",
    "    push rcx",
    "    push rdx",
    "    push rsi",
    "    push rdi",
    "    push rbp",
    "    push r8",
    "    push r9",
    "    push r10",
    "    push r11",
    "    push r12",
    "    push r13",
    "    push r14",
    "    push r15",
    // Stack alignment: CPU aligned RSP to 16 before pushing 5 qwords (40B) + error (8B)
    // + vector (8B) + 15 GPRs (120B) = 176 bytes (176 % 16 == 0).
    // Calling `mahi_exception_dispatch(&mut ExceptionFrame) -> u64` passes frame RSP in `rdi`
    // and returns the frame RSP to restore in `rax` (either unchanged or next thread's stack).
    "    mov rdi, rsp",
    "    cld",
    "    call {dispatch}",
    "    mov rsp, rax",
    "    pop r15",
    "    pop r14",
    "    pop r13",
    "    pop r12",
    "    pop r11",
    "    pop r10",
    "    pop r9",
    "    pop r8",
    "    pop rbp",
    "    pop rdi",
    "    pop rsi",
    "    pop rdx",
    "    pop rcx",
    "    pop rbx",
    "    pop rax",
    "    add rsp, 16",
    "    iretq",

    ".section .rdata,\"dr\"",
    ".balign 8",
    ".globl mahi_isr_stub_table",
    "mahi_isr_stub_table:",
    "    .quad mahi_isr_0",
    "    .quad mahi_isr_1",
    "    .quad mahi_isr_2",
    "    .quad mahi_isr_3",
    "    .quad mahi_isr_4",
    "    .quad mahi_isr_5",
    "    .quad mahi_isr_6",
    "    .quad mahi_isr_7",
    "    .quad mahi_isr_8",
    "    .quad mahi_isr_9",
    "    .quad mahi_isr_10",
    "    .quad mahi_isr_11",
    "    .quad mahi_isr_12",
    "    .quad mahi_isr_13",
    "    .quad mahi_isr_14",
    "    .quad mahi_isr_15",
    "    .quad mahi_isr_16",
    "    .quad mahi_isr_17",
    "    .quad mahi_isr_18",
    "    .quad mahi_isr_19",
    "    .quad mahi_isr_20",
    "    .quad mahi_isr_21",
    "    .quad mahi_isr_22",
    "    .quad mahi_isr_23",
    "    .quad mahi_isr_24",
    "    .quad mahi_isr_25",
    "    .quad mahi_isr_26",
    "    .quad mahi_isr_27",
    "    .quad mahi_isr_28",
    "    .quad mahi_isr_29",
    "    .quad mahi_isr_30",
    "    .quad mahi_isr_31",
    "    .quad mahi_isr_default",
    "    .quad mahi_isr_32",
    "    .quad mahi_isr_129",
    "    .quad mahi_isr_130",
    "    .quad mahi_isr_255",
    ".text",
    dispatch = sym mahi_exception_dispatch,
);

extern "C" {
    static mahi_isr_stub_table: [u64; 37];
}

/// Rust exception & IRQ dispatcher invoked by `mahi_common_isr_stub`.
/// Takes raw `*mut ExceptionFrame` to avoid `&mut` aliasing hazards across stack switches.
/// Returns the saved `ExceptionFrame` stack pointer (`RSP`) to restore on `iretq`.
extern "sysv64" fn mahi_exception_dispatch(frame_ptr: *mut ExceptionFrame) -> u64 {
    let frame_rsp = frame_ptr as u64;
    // SAFETY: `mahi_common_isr_stub` pushed a complete, 16-byte-aligned `ExceptionFrame` on the
    // current kernel stack with `IF = 0` (Interrupt Gate).
    let frame = unsafe { &mut *frame_ptr };
    let vector = frame.vector as u8;

    // Stage 3: LAPIC Periodic Timer IRQ (0x20).
    // EOI ordering invariant: vector 0x20 is an Interrupt Gate (`IF = 0`), so no nested timer IRQ
    // can preempt `sched::on_timer_irq` after EOI; EOI MUST precede the stack switch so that
    // switching into a freshly spawned thread clears the LAPIC ISR bit before `iretq` sets `IF=1`.
    if vector == apic_vec::LAPIC_TIMER {
        apic::lapic_eoi();
        return sched::on_timer_irq(frame_rsp);
    }

    // Stage 3: Cooperative yield_now() (`int 0x81`).
    if vector == apic_vec::COOP_YIELD {
        return sched::on_coop_yield(frame_rsp);
    }

    // Stage 3: Kernel thread exit (`int 0x82`).
    if vector == apic_vec::THREAD_EXIT {
        return sched::on_thread_exit(frame_rsp);
    }

    // Stage 3: LAPIC Spurious Interrupt Vector (0xFF) — MUST NOT send EOI (Intel SDM §10.9).
    if vector == apic_vec::LAPIC_SPURIOUS {
        return frame_rsp;
    }

    if vector == 3 {
        let count = BREAKPOINT_HITS.fetch_add(1, Ordering::AcqRel) + 1;
        serial_println!(
            "[mahi] IDT self-test: caught {} (vec=3, hit={}) at RIP={:#018x}, CS={:#06x}",
            exception_name(vector),
            count,
            frame.rip,
            frame.cs
        );
        return frame_rsp;
    }

    // Stage 4: Audited `copy_from_user` / `copy_to_user` hardware `#PF` recovery (re-arms CLAC).
    if vector == 14 && user::try_recover_uaccess_fault(frame) {
        return frame_rsp;
    }

    // Stage 2 / Stage 4: Controlled single-shot kernel `#PF` probe (guard page, RO write, SMAP test).
    if vector == 14 && PF_PROBE_ARMED.load(Ordering::Acquire) {
        let cr2 = cpu::read_cr2();
        let expected = PF_PROBE_EXPECTED_CR2.load(Ordering::Acquire);
        let recover = PF_PROBE_RECOVER_RIP.load(Ordering::Acquire);
        if cr2 == expected && recover != 0 {
            PF_PROBE_ARMED.store(false, Ordering::Release);
            PF_PROBE_ACTUAL_CR2.store(cr2, Ordering::Release);
            PF_PROBE_ERROR_CODE.store(frame.error_code, Ordering::Release);
            PF_PROBE_CAUGHT.store(true, Ordering::Release);
            frame.rip = recover;
            return frame_rsp;
        }
    }

    // Stage 4 & Stage 5: Fault originating in Ring 3 (`(CS & 3) == 3`) kills the user process
    // cleanly instead of crashing the kernel.
    if (frame.cs & 0x3) == 3 {
        let cr2 = if vector == 14 { cpu::read_cr2() } else { 0 };
        if user::is_user_process_active() {
            user::kill_faulting_user_process(vector, frame.error_code, cr2, frame.rip);
        }
        if sched::current_thread_is_user() {
            user::record_scheduled_user_fault(vector, frame.error_code, cr2, frame.rip);
            return sched::on_thread_exit(frame_rsp);
        }
    }

    serial_println!();
    serial_println!(
        "[mahi] FATAL CPU EXCEPTION: {} (vector={}, error_code={:#018x})",
        exception_name(vector),
        vector,
        frame.error_code
    );
    if vector == 14 {
        let pf = PageFaultError::decode(frame.error_code);
        serial_println!(
            "[mahi]   CR2={:#018x} (P={}, W/R={}, U/S={}, RSVD={}, I/D={})",
            cpu::read_cr2(),
            pf.present,
            pf.write,
            pf.user,
            pf.reserved_bit,
            pf.instruction_fetch
        );
    }
    serial_println!(
        "[mahi]   RIP={:#018x}  CS={:#06x}  RFLAGS={:#018x}",
        frame.rip,
        frame.cs,
        frame.rflags
    );
    serial_println!(
        "[mahi]   RSP={:#018x}  SS={:#06x}",
        frame.rsp,
        frame.ss
    );
    serial_println!(
        "[mahi]   RAX={:#018x} RBX={:#018x} RCX={:#018x} RDX={:#018x}",
        frame.rax,
        frame.rbx,
        frame.rcx,
        frame.rdx
    );
    serial_println!(
        "[mahi]   RSI={:#018x} RDI={:#018x} RBP={:#018x}",
        frame.rsi,
        frame.rdi,
        frame.rbp
    );

    qemu_exit::exit_failure();
}

/// Initialize and load our own GDT, 64-bit TSS (with IST1 double-fault stack), and 256-entry IDT.
///
/// Must be called once during early boot on the BSP after `ExitBootServices` with interrupts disabled.
pub fn init_tables() {
    if TABLES_LOADED.swap(true, Ordering::AcqRel) {
        return;
    }

    cpu::disable_interrupts();

    // SAFETY: Single-core boot path with IF=0 and `TABLES_LOADED` preventing re-entry.
    // All static tables live for `'static`.
    unsafe {
        // 1. Configure TSS with 16-byte-aligned top of dedicated Double Fault stack (IST1).
        let df_stack_base = DOUBLE_FAULT_STACK.get() as u64;
        let df_stack_top = (df_stack_base + core::mem::size_of::<Stack16K>() as u64) & !0xFu64;
        let tss = &mut *TSS.get();
        assert!(
            tss.set_ist(Tss64::DOUBLE_FAULT_IST_INDEX, df_stack_top),
            "IST1 stack alignment invalid"
        );

        // 2. Populate GDT with our TSS base address and load GDTR + segment registers + TR.
        let gdt = &mut *GDT.get();
        gdt.set_tss(TSS.get() as u64);
        let gdt_ptr = gdt.pointer();
        cpu::load_gdt_and_tss(&gdt_ptr, selectors::TSS);

        // 3. Populate all 256 IDT gates with our relocated assembly stubs and load IDTR.
        let idt = &mut *IDT.get();
        for vec in 0u8..32 {
            let ist = if vec == 8 {
                Tss64::DOUBLE_FAULT_IST_INDEX
            } else {
                0
            };
            let stub_addr = mahi_isr_stub_table[vec as usize];
            idt.set_gate(vec, stub_addr, selectors::KERNEL_CODE, ist, GateType::Interrupt, 0);
        }
        let default_stub = mahi_isr_stub_table[32];
        for vec in 32u16..256 {
            idt.set_gate(
                vec as u8,
                default_stub,
                selectors::KERNEL_CODE,
                0,
                GateType::Interrupt,
                0,
            );
        }
        // Install dedicated Stage 3 hardware & scheduler interrupt gates.
        idt.set_gate(
            apic_vec::LAPIC_TIMER,
            mahi_isr_stub_table[33],
            selectors::KERNEL_CODE,
            0,
            GateType::Interrupt,
            0,
        );
        idt.set_gate(
            apic_vec::COOP_YIELD,
            mahi_isr_stub_table[34],
            selectors::KERNEL_CODE,
            0,
            GateType::Interrupt,
            0,
        );
        idt.set_gate(
            apic_vec::THREAD_EXIT,
            mahi_isr_stub_table[35],
            selectors::KERNEL_CODE,
            0,
            GateType::Interrupt,
            0,
        );
        idt.set_gate(
            apic_vec::LAPIC_SPURIOUS,
            mahi_isr_stub_table[36],
            selectors::KERNEL_CODE,
            0,
            GateType::Interrupt,
            0,
        );
        let idt_ptr = idt.pointer();
        cpu::load_idt(&idt_ptr);
    }
}

/// Update `TSS.RSP0` with the active user thread's 16-byte-aligned Ring-0 kernel stack top
/// (Intel SDM Vol. 3A §8.7 Fig. 8-11). Hardware loads `RSP0` automatically on Ring 3 -> Ring 0
/// interrupt/exception entry.
pub fn set_tss_rsp0(stack_top: u64) -> bool {
    cpu::without_interrupts(|| {
        // SAFETY: Single-core BSP with `IF = 0`; `TSS` is `'static` and loaded via `LTR`.
        let tss = unsafe { &mut *TSS.get() };
        tss.set_rsp0(stack_top)
    })
}

/// Run a live `int3` (#BP) round-trip test proving our IDT catches and returns cleanly.
pub fn run_idt_selftest() -> bool {
    let before = BREAKPOINT_HITS.load(Ordering::Acquire);
    // SAFETY: `init_tables()` installed our returning `#BP` (vector 3) handler.
    unsafe {
        cpu::trigger_breakpoint_selftest();
    }
    let after = BREAKPOINT_HITS.load(Ordering::Acquire);
    after == before + 1
}

/// Deliberately perform a single-byte read at `addr` expecting a hardware `#PF` (vector 14)
/// with `CR2 == addr`. Returns `Some((cr2, error_code))` if `#PF` fired and recovered cleanly.
///
/// # Safety
/// Must only be called in single-core Ring 0 after `init_tables()` on an intentionally
/// unmapped guard page or SMAP-protected user page.
pub unsafe fn probe_expected_page_fault_read(addr: u64) -> Option<(u64, u64)> {
    PF_PROBE_CAUGHT.store(false, Ordering::Release);
    PF_PROBE_EXPECTED_CR2.store(addr, Ordering::Release);
    PF_PROBE_ACTUAL_CR2.store(0, Ordering::Release);
    PF_PROBE_ERROR_CODE.store(0, Ordering::Release);

    // SAFETY: Caller guarantees single-core Ring 0 with IDT vector 14 loaded; `PF_PROBE_ARMED`
    // redirects `#PF` at `CR2 == addr` cleanly to label `2:`.
    unsafe {
        asm!(
            "lea {rec}, [rip + 2f]",
            "mov [{rec_slot}], {rec}",
            "mov byte ptr [{armed_slot}], 1",
            "movzx {tmp:e}, byte ptr [{addr}]",
            "2:",
            "mov byte ptr [{armed_slot}], 0",
            addr = in(reg) addr,
            rec_slot = in(reg) &PF_PROBE_RECOVER_RIP as *const AtomicU64,
            armed_slot = in(reg) &PF_PROBE_ARMED as *const AtomicBool,
            rec = out(reg) _,
            tmp = out(reg) _,
            options(nostack),
        );
    }

    PF_PROBE_ARMED.store(false, Ordering::Release);
    if PF_PROBE_CAUGHT.load(Ordering::Acquire) {
        Some((
            PF_PROBE_ACTUAL_CR2.load(Ordering::Acquire),
            PF_PROBE_ERROR_CODE.load(Ordering::Acquire),
        ))
    } else {
        None
    }
}

/// Deliberately perform a single-byte write at `addr` expecting a hardware `#PF` (vector 14)
/// protection violation (`CR0.WP = 1`, `P = 1`, `W/R = 1`).
///
/// # Safety
/// `addr` must point to a mapped read-only kernel page (`KernelRoData`) with `CR0.WP = 1`.
pub unsafe fn probe_expected_page_fault_write(addr: u64) -> Option<(u64, u64)> {
    PF_PROBE_CAUGHT.store(false, Ordering::Release);
    PF_PROBE_EXPECTED_CR2.store(addr, Ordering::Release);
    PF_PROBE_ACTUAL_CR2.store(0, Ordering::Release);
    PF_PROBE_ERROR_CODE.store(0, Ordering::Release);

    // SAFETY: Caller guarantees `addr` is mapped read-only with `CR0.WP = 1` and IDT vector 14 loaded.
    unsafe {
        asm!(
            "lea {rec}, [rip + 2f]",
            "mov [{rec_slot}], {rec}",
            "mov byte ptr [{armed_slot}], 1",
            "mov byte ptr [{addr}], 0",
            "2:",
            "mov byte ptr [{armed_slot}], 0",
            addr = in(reg) addr,
            rec_slot = in(reg) &PF_PROBE_RECOVER_RIP as *const AtomicU64,
            armed_slot = in(reg) &PF_PROBE_ARMED as *const AtomicBool,
            rec = out(reg) _,
            options(nostack),
        );
    }

    PF_PROBE_ARMED.store(false, Ordering::Release);
    if PF_PROBE_CAUGHT.load(Ordering::Acquire) {
        Some((
            PF_PROBE_ACTUAL_CR2.load(Ordering::Acquire),
            PF_PROBE_ERROR_CODE.load(Ordering::Acquire),
        ))
    } else {
        None
    }
}
