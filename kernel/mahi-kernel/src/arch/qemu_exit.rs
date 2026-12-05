//! Clean QEMU `isa-debug-exit` shutdown and bare-metal halt fallback.
//!
//! Primary reference: QEMU `hw/misc/debugexit.c` (`-device isa-debug-exit,iobase=0xf4,iosize=0x04`).
//! Writing `val` to port `0xF4` causes QEMU to terminate with host exit code `(val << 1) | 1`:
//! - `EXIT_SUCCESS_CODE = 0x10` -> QEMU exits with status `33`.
//! - `EXIT_FAILURE_CODE = 0x11` -> QEMU exits with status `35`.
//!
//! If `isa-debug-exit` is not present (e.g., real hardware or QEMU without the device),
//! the port write is a no-op and execution falls through to `cpu::halt_forever()`.

use crate::arch::{cpu, io, serial};

const QEMU_DEBUG_EXIT_PORT: u16 = 0xF4;

/// Guest exit payload -> QEMU host exit code `(0x10 << 1) | 1 = 33`.
pub const EXIT_SUCCESS_CODE: u32 = 0x10;

/// Guest exit payload -> QEMU host exit code `(0x11 << 1) | 1 = 35`.
pub const EXIT_FAILURE_CODE: u32 = 0x11;

/// Flush serial output, signal clean success to QEMU if present, and halt cleanly.
pub fn exit_success() -> ! {
    serial::flush();
    // SAFETY: Port `0xF4` is QEMU's `isa-debug-exit` device in our test harness;
    // writing to it when absent falls through to `halt_forever()`.
    unsafe {
        io::outl(QEMU_DEBUG_EXIT_PORT, EXIT_SUCCESS_CODE);
    }
    cpu::halt_forever()
}

/// Flush serial output, signal failure to QEMU if present, and halt cleanly.
pub fn exit_failure() -> ! {
    serial::flush();
    // SAFETY: Same as `exit_success`, signaling failure exit code `35` to test runner.
    unsafe {
        io::outl(QEMU_DEBUG_EXIT_PORT, EXIT_FAILURE_CODE);
    }
    cpu::halt_forever()
}
