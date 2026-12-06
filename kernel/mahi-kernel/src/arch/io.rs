//! Minimal x86_64 port-mapped I/O primitives.
//!
//! Primary reference: Intel SDM Vol. 2A `IN` / Vol. 2B `OUT` instructions.
//! All `unsafe` port access in Stage 1 is confined to this module.

use core::arch::asm;

/// Read a single byte from x86 I/O port `port`.
///
/// # Safety
/// Caller must ensure `port` is a valid, safe-to-read hardware I/O port on the
/// current platform and that reading it does not violate device invariants.
#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let val: u8;
    // SAFETY: Caller upholds port validity; `in al, dx` only reads from the port.
    unsafe {
        asm!(
            "in al, dx",
            out("al") val,
            in("dx") port,
            options(nomem, nostack, preserves_flags)
        );
    }
    val
}

/// Write a single byte `val` to x86 I/O port `port`.
///
/// # Safety
/// Caller must ensure `port` is a valid hardware I/O port and `val` is safe to write.
#[inline]
pub unsafe fn outb(port: u16, val: u8) {
    // SAFETY: Caller upholds port and value validity.
    unsafe {
        asm!(
            "out dx, al",
            in("dx") port,
            in("al") val,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Write a 32-bit dword `val` to x86 I/O port `port`.
///
/// # Safety
/// Caller must ensure `port` supports 32-bit port writes and `val` is safe to write.
#[inline]
pub unsafe fn outl(port: u16, val: u32) {
    // SAFETY: Caller upholds port and value validity.
    unsafe {
        asm!(
            "out dx, eax",
            in("dx") port,
            in("eax") val,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Read a 32-bit dword from x86 I/O port `port`.
///
/// # Safety
/// Caller must ensure `port` is a valid 32-bit-readable hardware I/O port (e.g. PCI `0xCFC`).
#[inline]
pub unsafe fn inl(port: u16) -> u32 {
    let val: u32;
    // SAFETY: Caller upholds port validity; `in eax, dx` only reads from the port.
    unsafe {
        asm!(
            "in eax, dx",
            out("eax") val,
            in("dx") port,
            options(nomem, nostack, preserves_flags)
        );
    }
    val
}

/// Short I/O bus delay (~1 µs) by writing 0 to the traditional PC POST diagnostic port `0x80`.
///
/// Used between back-to-back legacy 8259A PIC ICW writes on PC-compatible chipsets.
///
/// # Safety
/// Caller must be running on an x86 PC-compatible platform where port `0x80` is a harmless POST port.
#[inline]
pub unsafe fn io_wait() {
    // SAFETY: Port 0x80 is the standard x86 diagnostic/delay port.
    unsafe { outb(0x80, 0) }
}
