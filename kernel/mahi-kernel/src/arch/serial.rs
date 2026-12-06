//! PC16550D / NS16550D COM1 (`0x3F8`) serial console driver.
//!
//! Primary reference: National Semiconductor / TI PC16550D Datasheet (SNLS378B),
//! Section 8 ("Register Summary", Table 1).

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

use mahi_arch::serial_regs::{baud_divisor, fcr, lcr, lsr, mcr, offset, COM1_BASE};

use crate::arch::io::{inb, outb};

/// Maximum spin iterations while waiting for UART transmitter readiness,
/// preventing an infinite hang on systems without a wired 16550 UART.
const TX_SPIN_LIMIT: u32 = 100_000;

static SERIAL_READY: AtomicBool = AtomicBool::new(false);

/// Zero-sized handle for writing formatted text to COM1 (`0x3F8`).
pub struct SerialWriter;

/// Initialize COM1 (`0x3F8`) at 115200 baud, 8N1, FIFOs enabled, polling mode.
///
/// Returns `true` if the PC16550D loopback self-test passed (or UART responded).
pub fn init() -> bool {
    let (dll, dlm) = match baud_divisor(115_200) {
        Some(pair) => pair,
        None => return false,
    };

    // SAFETY: Standard IBM PC / QEMU Q35 COM1 I/O ports `0x3F8..=0x3FF`.
    // Configured in polled mode (IER = 0) before interrupts are enabled.
    unsafe {
        // 1. Disable all UART interrupts.
        outb(COM1_BASE + offset::IER_OR_DLM, 0x00);

        // 2. Enable DLAB to program the 16-bit baud-rate divisor (115200 baud -> divisor 1).
        outb(COM1_BASE + offset::LCR, lcr::DLAB);
        outb(COM1_BASE + offset::DATA_OR_DLL, dll);
        outb(COM1_BASE + offset::IER_OR_DLM, dlm);

        // 3. Clear DLAB and configure 8 data bits, no parity, 1 stop bit (8N1).
        outb(COM1_BASE + offset::LCR, lcr::DATA_8N1);

        // 4. Enable and clear 16-byte RX/TX FIFOs with 14-byte trigger threshold.
        outb(COM1_BASE + offset::IIR_OR_FCR, fcr::ENABLE_CLEAR_14B);

        // 5. Run PC16550D internal loopback self-test with probe byte 0xAE.
        outb(COM1_BASE + offset::MCR, mcr::SELF_TEST);
        outb(COM1_BASE + offset::DATA_OR_DLL, 0xAE);
        let loopback = inb(COM1_BASE + offset::DATA_OR_DLL);

        // 6. Switch to normal operational mode (DTR + RTS + OUT2).
        outb(COM1_BASE + offset::MCR, mcr::NORMAL);

        let ok = loopback == 0xAE;
        SERIAL_READY.store(ok, Ordering::Release);
        ok
    }
}

/// Write a single raw byte to COM1, converting `\n` into `\r\n` for standard terminals.
pub fn write_byte(byte: u8) {
    crate::arch::cpu::without_interrupts(|| {
        if !SERIAL_READY.load(Ordering::Acquire) {
            return;
        }
        if byte == b'\n' {
            write_raw_byte(b'\r');
        }
        write_raw_byte(byte);
    });
}

/// Write a byte slice (e.g., validated kernel copy from Ring 3 `sys_write`) atomically to COM1.
pub fn write_bytes(bytes: &[u8]) {
    crate::arch::cpu::without_interrupts(|| {
        if !SERIAL_READY.load(Ordering::Acquire) {
            return;
        }
        for &byte in bytes {
            if byte == b'\n' {
                write_raw_byte(b'\r');
            }
            write_raw_byte(byte);
        }
    });
}

fn write_raw_byte(byte: u8) {
    // SAFETY: COM1 was initialized by `init()`, `SERIAL_READY` is true, and caller masked IRQs.
    unsafe {
        for _ in 0..TX_SPIN_LIMIT {
            if (inb(COM1_BASE + offset::LSR) & lsr::THRE) != 0 {
                break;
            }
            core::hint::spin_loop();
        }
        outb(COM1_BASE + offset::DATA_OR_DLL, byte);
    }
}

/// Wait until both the Transmitter Holding Register and Shift Register are empty (`LSR.TEMT`).
pub fn flush() {
    crate::arch::cpu::without_interrupts(|| {
        if !SERIAL_READY.load(Ordering::Acquire) {
            return;
        }
        // SAFETY: Reading COM1 LSR (`0x3FD`) is side-effect free.
        unsafe {
            for _ in 0..TX_SPIN_LIMIT {
                if (inb(COM1_BASE + offset::LSR) & lsr::TEMT) != 0 {
                    break;
                }
                core::hint::spin_loop();
            }
        }
    });
}

impl Write for SerialWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            write_byte(b);
        }
        Ok(())
    }
}

pub fn _print(args: fmt::Arguments<'_>) {
    crate::arch::cpu::without_interrupts(|| {
        let _ = SerialWriter.write_fmt(args);
    });
}

#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => {{
        $crate::arch::serial::_print(core::format_args!($($arg)*));
    }};
}

#[macro_export]
macro_rules! serial_println {
    () => {{
        $crate::serial_print!("\n");
    }};
    ($fmt:expr $(, $($arg:tt)*)?) => {{
        $crate::serial_print!(concat!($fmt, "\n") $(, $($arg)*)?);
    }};
}
