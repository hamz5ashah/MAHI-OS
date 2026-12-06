//! Pure `#![forbid(unsafe_code)]` x86_64 SYSCALL/SYSRET MSR encoders, Ring-3 address range
//! validation, and Mahi Stage 4 syscall ABI definitions.
//!
//! Primary references:
//! - Intel SDM Vol. 2B `SYSCALL` and `SYSRET` instruction reference
//! - Intel SDM Vol. 3A Section 5.8.8 (Fast System Calls in 64-Bit Mode)
//! - Intel SDM Vol. 3A Section 4.6 (SMAP & `RFLAGS.AC` bit 18)
//! - Intel SDM Vol. 4 Table 2-2 (Architectural MSRs `0xC000_0080..0xC000_0102`)

use crate::gdt::selectors;

/// `IA32_EFER` (Extended Feature Enable Register, MSR `0xC000_0080`).
pub const IA32_EFER_MSR: u32 = 0xC000_0080;
/// `IA32_STAR` (Ring 0 / Ring 3 CS/SS selector bases for `SYSCALL`/`SYSRET`, MSR `0xC000_0081`).
pub const IA32_STAR_MSR: u32 = 0xC000_0081;
/// `IA32_LSTAR` (64-bit `SYSCALL` target RIP, MSR `0xC000_0082`).
pub const IA32_LSTAR_MSR: u32 = 0xC000_0082;
/// `IA32_FMASK` (RFLAGS mask cleared on `SYSCALL`, MSR `0xC000_0084`).
pub const IA32_FMASK_MSR: u32 = 0xC000_0084;
/// `IA32_GS_BASE` (Active `GS` segment base address, MSR `0xC000_0101`).
pub const IA32_GS_BASE_MSR: u32 = 0xC000_0101;
/// `IA32_KERNEL_GS_BASE` (Swapped with `IA32_GS_BASE` by `SWAPGS`, MSR `0xC000_0102`).
pub const IA32_KERNEL_GS_BASE_MSR: u32 = 0xC000_0102;

/// `IA32_EFER.SCE` (bit 0): enables `SYSCALL` and `SYSRET` instructions.
pub const EFER_SCE: u64 = 1 << 0;

/// RFLAGS bit constants relevant to Ring 3 / `SYSCALL` / SMAP.
pub mod rflags {
    /// Bit 1: architecturally always 1.
    pub const RESERVED_1: u64 = 1 << 1;
    /// Bit 8: Trap Flag (`TF`) — cleared on `SYSCALL` to prevent Ring 0 single-step leaks.
    pub const TF: u64 = 1 << 8;
    /// Bit 9: Interrupt Enable Flag (`IF`) — cleared on `SYSCALL`, forced 1 on Ring 3 return.
    pub const IF: u64 = 1 << 9;
    /// Bit 10: Direction Flag (`DF`) — cleared on `SYSCALL` per SysV64 ABI.
    pub const DF: u64 = 1 << 10;
    /// Bits 13:12: I/O Privilege Level (`IOPL`) — forced 0 for Ring 3.
    pub const IOPL_MASK: u64 = 0b11 << 12;
    /// Bit 14: Nested Task (`NT`) — cleared on `SYSCALL`.
    pub const NT: u64 = 1 << 14;
    /// Bit 16: Resume Flag (`RF`).
    pub const RF: u64 = 1 << 16;
    /// Bit 17: Virtual-8086 Mode (`VM`).
    pub const VM: u64 = 1 << 17;
    /// Bit 18: Alignment Check / SMAP Override (`AC`) — MUST be cleared on `SYSCALL` so
    /// user mode cannot bypass `CR4.SMAP` in Ring 0 (Intel SDM Vol. 3A §4.6).
    pub const AC: u64 = 1 << 18;
    /// Bit 19: Virtual Interrupt Flag (`VIF`).
    pub const VIF: u64 = 1 << 19;
    /// Bit 20: Virtual Interrupt Pending (`VIP`).
    pub const VIP: u64 = 1 << 20;

    /// Initial safe `RFLAGS` for newly entered Ring 3 threads (`IF=1`, reserved bit 1 set, `IOPL=0`, `AC=0`).
    pub const USER_DEFAULT: u64 = RESERVED_1 | IF;

    /// `IA32_FMASK` value cleared atomically by hardware on `SYSCALL` entry.
    pub const SYSCALL_FMASK: u64 = TF | IF | DF | NT | AC;
}

/// Canonical user virtual address space bounds for Mahi Stage 4 processes.
///
/// - Lower bound (`0x0000_0080_0000_0000`, PML4 index 1 = 512 GiB) stays strictly above
///   PML4 index 0 (which carries supervisor-only identity RAM, UEFI PE kernel image, and MMIO).
/// - Upper bound (`0x0000_7FFF_FFFF_0000`) stays strictly below the non-canonical hole
///   (`0x0000_8000_0000_0000`) with a 64 KiB unmapped safety margin.
pub const USER_SPACE_MIN: u64 = 0x0000_0080_0000_0000;
pub const USER_SPACE_MAX: u64 = 0x0000_7FFF_FFFF_0000;

/// Default user ELF load address inside PML4[1].
pub const USER_DEFAULT_CODE_BASE: u64 = 0x0000_0080_0040_0000;
/// Default user stack guarded region base (4 KiB lower guard + 16 KiB stack + 4 KiB upper guard).
pub const USER_STACK_GUARDED_BASE: u64 = 0x0000_0080_1000_0000;
pub const USER_STACK_PAGES: usize = 4; // 16 KiB usable user stack

/// Maximum single `sys_write` payload accepted in Stage 4 (prevents unbounded kernel loops).
pub const MAX_SYS_WRITE_LEN: usize = 4096;

/// Mahi Stage 4 minimal syscall numbers (matching x86_64 Linux ABI numbering for clarity).
pub mod nr {
    /// `sys_write(fd: u64, buf: *const u8, len: usize) -> isize`
    pub const SYS_WRITE: u64 = 1;
    /// `sys_exit(code: u64) -> !`
    pub const SYS_EXIT: u64 = 60;
}

/// Negative errno return values returned in `RAX` on syscall error.
pub mod errno {
    /// Bad file descriptor (`fd` not 1 or 2).
    pub const EBADF: i64 = -9;
    /// Bad user address / faulted user copy / kernel or unmapped pointer.
    pub const EFAULT: i64 = -14;
    /// Invalid argument (e.g., excessive length or unsupported flag).
    pub const EINVAL: i64 = -22;
    /// Unknown syscall number.
    pub const ENOSYS: i64 = -38;
}

/// Encode `IA32_STAR` for Mahi's GDT selector layout (Intel SDM Vol. 2B `SYSCALL`/`SYSRET`).
///
/// - `STAR[47:32] = 0x0008` (`KERNEL_CODE`):
///   - `SYSCALL` loads `CS = 0x08`, `SS = 0x08 + 8 = 0x10` (`KERNEL_DATA`).
/// - `STAR[63:48] = 0x0010` (`KERNEL_DATA` base):
///   - 64-bit `SYSRET` loads `SS = (0x10 + 8) | 3 = 0x1B` (`USER_DATA`),
///     `CS = (0x10 + 16) | 3 = 0x23` (`USER_CODE`).
pub const fn encode_mahi_star() -> u64 {
    let syscall_cs = selectors::KERNEL_CODE.raw() as u64; // 0x0008
    let sysret_base = selectors::KERNEL_DATA.raw() as u64; // 0x0010 -> SS=0x1B, CS=0x23
    (sysret_base << 48) | (syscall_cs << 32)
}

/// Verify that a `STAR` value produces Mahi's exact GDT selectors on `SYSCALL` and `SYSRETQ`.
pub const fn verify_star_selectors(star: u64) -> bool {
    let syscall_base = ((star >> 32) & 0xFFFF) as u16;
    let sysret_base = ((star >> 48) & 0xFFFF) as u16;

    let sc_cs = syscall_base & 0xFFFC;
    let sc_ss = syscall_base.wrapping_add(8) & 0xFFFC;
    let sr_ss = sysret_base.wrapping_add(8) | 3;
    let sr_cs = sysret_base.wrapping_add(16) | 3;

    sc_cs == selectors::KERNEL_CODE.raw()
        && sc_ss == selectors::KERNEL_DATA.raw()
        && sr_ss == selectors::USER_DATA.raw()
        && sr_cs == selectors::USER_CODE.raw()
}

/// Sanitize user `RFLAGS` before returning to Ring 3 via `SYSRETQ` or `IRETQ`.
#[inline]
pub const fn sanitize_user_rflags(raw: u64) -> u64 {
    let forbidden =
        rflags::IOPL_MASK | rflags::TF | rflags::NT | rflags::RF | rflags::VM | rflags::AC
            | rflags::VIF | rflags::VIP;
    ((raw & !forbidden) & 0x0000_0000_003F_FFFF) | rflags::USER_DEFAULT
}

/// Validate that a `SYSRETQ` return `RIP` (`RCX`) is strictly within canonical user space.
///
/// Prevents non-canonical `SYSRET` `#GP` in Ring 0 (CVE-2012-0217).
#[inline]
pub const fn is_valid_user_return_rip(rip: u64) -> bool {
    rip >= USER_SPACE_MIN && rip < USER_SPACE_MAX
}

/// Validate a user-supplied buffer `[ptr, ptr + len)` against Mahi's user address space bounds.
///
/// Rejects NULL, low kernel/identity addresses (`< USER_SPACE_MIN`), non-canonical or higher-half
/// kernel addresses (`>= USER_SPACE_MAX`), and 64-bit address wraparound with `errno::EFAULT`.
pub const fn validate_user_range(ptr: u64, len: usize) -> Result<(u64, usize), i64> {
    if len == 0 {
        // Zero-length buffer still must not point outside user space if non-null,
        // or return Ok((ptr, 0)) if ptr == 0? Reject kernel addresses even for len == 0.
        if ptr == 0 || (ptr >= USER_SPACE_MIN && ptr < USER_SPACE_MAX) {
            return Ok((ptr, 0));
        }
        return Err(errno::EFAULT);
    }

    if ptr < USER_SPACE_MIN || ptr >= USER_SPACE_MAX {
        return Err(errno::EFAULT);
    }
    let Some(end) = ptr.checked_add(len as u64) else {
        return Err(errno::EFAULT);
    };
    if end > USER_SPACE_MAX {
        return Err(errno::EFAULT);
    }
    Ok((ptr, len))
}

/// Validate `sys_write(fd, ptr, len)` arguments prior to calling `copy_from_user`.
pub const fn validate_sys_write_args(fd: u64, ptr: u64, len: u64) -> Result<(u64, u64, usize), i64> {
    if fd != 1 && fd != 2 {
        return Err(errno::EBADF);
    }
    if len > MAX_SYS_WRITE_LEN as u64 {
        return Err(errno::EINVAL);
    }
    let (valid_ptr, valid_len) = match validate_user_range(ptr, len as usize) {
        Ok(pair) => pair,
        Err(e) => return Err(e),
    };
    Ok((fd, valid_ptr, valid_len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn star_and_fmask_match_intel_sdm_and_mahi_gdt() {
        let star = encode_mahi_star();
        assert_eq!(star, 0x0010_0008_0000_0000);
        assert!(verify_star_selectors(star));

        // FMASK must mask TF, IF, DF, NT, and SMAP AC bit 18.
        assert_eq!(rflags::SYSCALL_FMASK, 0x0004_4700);
        assert_ne!(rflags::SYSCALL_FMASK & rflags::AC, 0);
        assert_ne!(rflags::SYSCALL_FMASK & rflags::IF, 0);
        assert_ne!(rflags::SYSCALL_FMASK & rflags::DF, 0);

        // User RFLAGS sanitization strips IOPL, AC, TF while forcing IF=1 and bit 1.
        let dirty = rflags::IOPL_MASK | rflags::AC | rflags::TF | (1 << 6); // ZF=1
        let clean = sanitize_user_rflags(dirty);
        assert_eq!(clean & rflags::IOPL_MASK, 0);
        assert_eq!(clean & rflags::AC, 0);
        assert_eq!(clean & rflags::TF, 0);
        assert_ne!(clean & rflags::IF, 0);
        assert_ne!(clean & (1 << 6), 0);
    }

    #[test]
    fn user_range_and_sys_write_validation_reject_bad_pointers() {
        // Valid user range
        assert_eq!(
            validate_user_range(USER_DEFAULT_CODE_BASE, 64),
            Ok((USER_DEFAULT_CODE_BASE, 64))
        );
        // Null pointer with non-zero length
        assert_eq!(validate_user_range(0, 1), Err(errno::EFAULT));
        // Low kernel identity map (PML4[0])
        assert_eq!(validate_user_range(0x0DC0_0000, 16), Err(errno::EFAULT));
        // Higher-half kernel heap
        assert_eq!(
            validate_user_range(0xFFFF_A000_0000_1000, 16),
            Err(errno::EFAULT)
        );
        // Non-canonical hole
        assert_eq!(
            validate_user_range(0x0000_8000_0000_0000, 1),
            Err(errno::EFAULT)
        );
        // Wraparound / crossing USER_SPACE_MAX
        assert_eq!(
            validate_user_range(USER_SPACE_MAX - 8, 16),
            Err(errno::EFAULT)
        );
        assert_eq!(validate_user_range(u64::MAX - 4, 16), Err(errno::EFAULT));

        // sys_write checks fd, len cap, and pointer range
        assert_eq!(
            validate_sys_write_args(3, USER_DEFAULT_CODE_BASE, 4),
            Err(errno::EBADF)
        );
        assert_eq!(
            validate_sys_write_args(1, USER_DEFAULT_CODE_BASE, (MAX_SYS_WRITE_LEN + 1) as u64),
            Err(errno::EINVAL)
        );
        assert_eq!(
            validate_sys_write_args(1, 0xFFFF_A000_0000_1000, 4),
            Err(errno::EFAULT)
        );
        assert_eq!(
            validate_sys_write_args(2, USER_DEFAULT_CODE_BASE, 12),
            Ok((2, USER_DEFAULT_CODE_BASE, 12))
        );
        assert!(!is_valid_user_return_rip(0x0000_8000_0000_0000));
        assert!(is_valid_user_return_rip(USER_DEFAULT_CODE_BASE));
    }
}
