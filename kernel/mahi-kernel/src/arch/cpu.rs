//! Minimal audited x86_64 privileged CPU instructions and security register setup.
//!
//! Primary references:
//! - Intel SDM Vol. 2A `CPUID`, `LGDT`, `LIDT`, `LTR`, `RDMSR`, `WRMSR`
//! - Intel SDM Vol. 3A Section 2.5 (Control Registers `CR0`, `CR2`, `CR4`)
//! - Intel SDM Vol. 3A Section 3.5.1 (GDT loading and segment reload)
//! - Intel SDM Vol. 3A Section 6.14 (IDT loading)

use core::arch::asm;

use mahi_arch::gdt::{selectors, DescriptorTablePointer, SegmentSelector};
use mahi_arch::security::{
    plan_hardening, CpuSecurityFeatures, HardeningPlan, IA32_EFER_MSR,
};

/// Disable maskable hardware interrupts (`CLI`).
#[inline]
pub fn disable_interrupts() {
    // SAFETY: Clearing RFLAGS.IF is always safe in Ring 0.
    unsafe {
        asm!("cli", options(nomem, nostack));
    }
}

/// Enable maskable hardware interrupts (`STI`).
///
/// # Safety
/// Caller must ensure IDT handlers, PIC/APIC routing, and stack state are initialized.
#[inline]
pub unsafe fn enable_interrupts() {
    // SAFETY: Caller guarantees IDT, PIC/APIC, and stack state are ready for IRQs.
    unsafe {
        asm!("sti", options(nomem, nostack));
    }
}

/// Returns true if `RFLAGS.IF` (bit 9) is currently set.
#[inline]
pub fn interrupts_enabled() -> bool {
    let rflags: u64;
    // SAFETY: `pushfq; pop` reads architectural RFLAGS without side effects.
    unsafe {
        asm!("pushfq; pop {}", out(reg) rflags, options(nomem, preserves_flags));
    }
    (rflags & (1 << 9)) != 0
}

/// Execute `f` with maskable hardware interrupts disabled, restoring prior `IF` state afterward.
#[inline]
pub fn without_interrupts<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let was_enabled = interrupts_enabled();
    if was_enabled {
        disable_interrupts();
    }
    let out = f();
    if was_enabled {
        // SAFETY: Re-enabling IF restores the exact state that was active before entering.
        unsafe {
            enable_interrupts();
        }
    }
    out
}

/// Execute a single `HLT` instruction to sleep until the next unmasked interrupt arrives.
#[inline]
pub fn halt_once() {
    // SAFETY: `HLT` in Ring 0 halts cleanly until the next interrupt.
    unsafe {
        asm!("hlt", options(nomem, nostack, preserves_flags));
    }
}

/// Pivot execution onto a freshly mapped guarded kernel stack (`new_stack_top`) and invoke
/// `entry(arg)` without ever returning to the previous stack.
///
/// # Safety
/// - `new_stack_top` must be 16-byte aligned and point to the exclusive top of a valid,
///   mapped, writable Ring-0 stack region.
/// - Must be called with interrupts disabled (`IF = 0`).
pub unsafe fn pivot_to_guarded_stack(
    new_stack_top: u64,
    entry: extern "sysv64" fn(u64) -> !,
    arg: u64,
) -> ! {
    let aligned_top = new_stack_top & !0xFu64;
    // SAFETY: Caller guarantees `aligned_top` is a valid mapped Ring-0 stack top and IF=0;
    // `call` pushes 8B return addr onto 16B-aligned RSP so `entry` observes SysV64 RSP%16==8.
    unsafe {
        asm!(
            "mov rsp, {top}",
            "xor rbp, rbp",
            "mov rdi, {arg}",
            "call {entry}",
            "2: cli",
            "hlt",
            "jmp 2b",
            top = in(reg) aligned_top,
            entry = in(reg) entry,
            arg = in(reg) arg,
            options(noreturn),
        );
    }
}

/// Disable interrupts and halt the CPU forever (`CLI; HLT` loop).
pub fn halt_forever() -> ! {
    disable_interrupts();
    loop {
        // SAFETY: HLT in Ring 0 with interrupts disabled parks the core cleanly.
        unsafe {
            asm!("hlt", options(nomem, nostack));
        }
    }
}

/// Load a new GDT, far-reload `CS`, reload `DS/ES/SS`, zero `FS/GS`, and load `TR`.
///
/// # Safety
/// - `gdt_ptr` must point to a valid, `'static` `GdtTable` containing valid 64-bit
///   `KERNEL_CODE` (`0x08`), `KERNEL_DATA` (`0x10`), and Available 64-bit TSS (`0x28`).
/// - Must be called in Ring 0 with interrupts disabled.
pub unsafe fn load_gdt_and_tss(
    gdt_ptr: &DescriptorTablePointer,
    tss_selector: SegmentSelector,
) {
    let kcs = selectors::KERNEL_CODE.raw() as u64;
    let kds = selectors::KERNEL_DATA.raw();
    let tr = tss_selector.raw();

    // SAFETY: Caller guarantees valid static GDT and TSS descriptors at the fixed selectors.
    unsafe {
        asm!(
            "lgdt [{gdt_ptr}]",
            // Reload CS via 64-bit far return (`retfq` / `o64 retf` in Intel syntax).
            "push {kcs}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            // Reload data/stack segment selectors.
            "mov ds, {kds:x}",
            "mov es, {kds:x}",
            "mov ss, {kds:x}",
            // Zero FS and GS selectors (Stage 4 will configure per-CPU GS_BASE via MSR).
            "xor {tmp:e}, {tmp:e}",
            "mov fs, {tmp:x}",
            "mov gs, {tmp:x}",
            // Load the 64-bit Task Register.
            "ltr {tr:x}",
            gdt_ptr = in(reg) gdt_ptr,
            kcs = in(reg) kcs,
            kds = in(reg) kds,
            tr = in(reg) tr,
            tmp = out(reg) _,
        );
    }
}

/// Load the 64-bit Interrupt Descriptor Table (`LIDT`).
///
/// # Safety
/// `idt_ptr` must reference a valid, `'static` 256-entry `IdtTable` whose gate selectors
/// and handler addresses are valid in the currently loaded GDT and address space.
pub unsafe fn load_idt(idt_ptr: &DescriptorTablePointer) {
    // SAFETY: Caller guarantees valid static IDT.
    unsafe {
        asm!(
            "lidt [{idt_ptr}]",
            idt_ptr = in(reg) idt_ptr,
            options(readonly, nostack, preserves_flags),
        );
    }
}

/// Execute `CPUID` with the given `leaf` (`EAX`) and `subleaf` (`ECX`).
///
/// Uses Rust's architectural `core::arch::x86_64::__cpuid_count` intrinsic so LLVM
/// handles `RBX` preservation cleanly without manual inline assembly.
pub fn cpuid(leaf: u32, subleaf: u32) -> (u32, u32, u32, u32) {
    let res = core::arch::x86_64::__cpuid_count(leaf, subleaf);
    (res.eax, res.ebx, res.ecx, res.edx)
}

#[inline]
pub fn read_cr0() -> u64 {
    let val: u64;
    // SAFETY: Reading CR0 is side-effect free in Ring 0.
    unsafe {
        asm!("mov {}, cr0", out(reg) val, options(nomem, nostack, preserves_flags));
    }
    val
}

/// # Safety
/// Caller must only set architecturally valid CR0 bits compatible with long mode.
#[inline]
pub unsafe fn write_cr0(val: u64) {
    // SAFETY: Caller guarantees `val` preserves valid long-mode CR0 bits.
    unsafe {
        asm!("mov cr0, {}", in(reg) val, options(nomem, nostack, preserves_flags));
    }
}

#[inline]
pub fn read_cr2() -> u64 {
    let val: u64;
    // SAFETY: Reading CR2 (page-fault linear address) is side-effect free in Ring 0.
    unsafe {
        asm!("mov {}, cr2", out(reg) val, options(nomem, nostack, preserves_flags));
    }
    val
}

#[inline]
pub fn read_cr3() -> u64 {
    let val: u64;
    // SAFETY: Reading CR3 (PML4 physical base) is side-effect free in Ring 0.
    unsafe {
        asm!("mov {}, cr3", out(reg) val, options(nomem, nostack, preserves_flags));
    }
    val
}

/// Load a new 4-level page-table root (`PML4` 4 KiB-aligned physical address) into `CR3`
/// (Intel SDM Vol. 3A Section 4.5, Section 2.5).
///
/// # Safety
/// `pml4_phys` must be 4 KiB-aligned and map the currently executing code, stack, GDT,
/// TSS, and IDT with valid supervisor permissions.
#[inline]
pub unsafe fn write_cr3(pml4_phys: u64) {
    debug_assert_eq!(pml4_phys & 0xFFF, 0);
    // SAFETY: Caller guarantees `pml4_phys` maps active kernel code, stacks, and descriptor tables.
    unsafe {
        asm!("mov cr3, {}", in(reg) pml4_phys, options(nostack, preserves_flags));
    }
}

/// Invalidate a single TLB entry for virtual address `va` (`INVLPG`, Intel SDM Vol. 3A §4.10.4).
#[allow(dead_code)]
#[inline]
pub fn invlpg(va: u64) {
    // SAFETY: `invlpg` never faults and only invalidates cached TLB translations.
    unsafe {
        asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags));
    }
}

#[inline]
pub fn read_rsp() -> u64 {
    let val: u64;
    // SAFETY: Reading RSP is side-effect free.
    unsafe {
        asm!("mov {}, rsp", out(reg) val, options(nomem, nostack, preserves_flags));
    }
    val
}

#[inline]
pub fn read_cr4() -> u64 {
    let val: u64;
    // SAFETY: Reading CR4 is side-effect free in Ring 0.
    unsafe {
        asm!("mov {}, cr4", out(reg) val, options(nomem, nostack, preserves_flags));
    }
    val
}

/// # Safety
/// Caller must ensure every enabled CR4 feature bit is supported by CPUID.
#[inline]
pub unsafe fn write_cr4(val: u64) {
    // SAFETY: Caller guarantees every set bit in `val` is supported by CPUID.
    unsafe {
        asm!("mov cr4, {}", in(reg) val, options(nomem, nostack, preserves_flags));
    }
}

/// Read a 64-bit Model-Specific Register (`RDMSR`).
///
/// # Safety
/// Caller must ensure `msr` is a valid architectural MSR on this CPU.
#[inline]
pub unsafe fn read_msr(msr: u32) -> u64 {
    let lo: u32;
    let hi: u32;
    // SAFETY: Caller guarantees `msr` is a valid architectural MSR on this CPU.
    unsafe {
        asm!(
            "rdmsr",
            in("ecx") msr,
            out("eax") lo,
            out("edx") hi,
            options(nomem, nostack, preserves_flags),
        );
    }
    ((hi as u64) << 32) | (lo as u64)
}

/// Write a 64-bit Model-Specific Register (`WRMSR`).
///
/// # Safety
/// Caller must ensure `msr` is valid and `val` preserves all required reserved/mode bits.
#[inline]
pub unsafe fn write_msr(msr: u32, val: u64) {
    let lo = val as u32;
    let hi = (val >> 32) as u32;
    // SAFETY: Caller guarantees `msr` and `val` are architecturally valid.
    unsafe {
        asm!(
            "wrmsr",
            in("ecx") msr,
            in("eax") lo,
            in("edx") hi,
            options(nomem, nostack, preserves_flags),
        );
    }
}

/// Query CPUID for NX, SMEP, and SMAP support.
pub fn query_security_features() -> CpuSecurityFeatures {
    let (max_basic, _, _, _) = cpuid(0, 0);
    let leaf7_ebx = if max_basic >= 7 {
        cpuid(7, 0).1
    } else {
        0
    };
    let (max_ext, _, _, _) = cpuid(0x8000_0000, 0);
    let ext1_edx = if max_ext >= 0x8000_0001 {
        cpuid(0x8000_0001, 0).3
    } else {
        0
    };
    CpuSecurityFeatures::from_cpuid(max_basic, leaf7_ebx, max_ext, ext1_edx)
}

/// Enable supported CPU architectural mitigations (`CR0.WP`, `IA32_EFER.NXE`, `CR4.SMEP`, `CR4.SMAP`).
///
/// # Safety
/// Must be called in Ring 0 while running on supervisor-only (`U/S = 0`) page tables
/// (guaranteed by OVMF identity maps and later by Stage 2 kernel page tables).
pub unsafe fn apply_cpu_hardening() -> (CpuSecurityFeatures, HardeningPlan) {
    let features = query_security_features();
    let cur_cr0 = read_cr0();
    let cur_cr4 = read_cr4();
    // SAFETY: `IA32_EFER` (`0xC000_0080`) is architectural on all x86_64 CPUs.
    let cur_efer = unsafe { read_msr(IA32_EFER_MSR) };

    let plan = plan_hardening(cur_cr0, cur_cr4, cur_efer, features);

    // SAFETY: `plan_hardening` only sets CR0.WP and CPUID-verified NXE/SMEP/SMAP bits.
    unsafe {
        if plan.new_efer != cur_efer {
            write_msr(IA32_EFER_MSR, plan.new_efer);
        }
        if plan.new_cr0 != cur_cr0 {
            write_cr0(plan.new_cr0);
        }
        if plan.new_cr4 != cur_cr4 {
            write_cr4(plan.new_cr4);
        }
    }

    (features, plan)
}

/// Trigger software breakpoint `#BP` (vector 3) to verify IDT dispatch and `iretq` return.
///
/// # Safety
/// Must only be called after our own IDT with a returning `#BP` handler is loaded.
pub unsafe fn trigger_breakpoint_selftest() {
    // SAFETY: Our Stage 1 IDT installs a safe returning handler for vector 3 (`#BP`).
    unsafe {
        asm!("int3", clobber_abi("sysv64"));
    }
}
