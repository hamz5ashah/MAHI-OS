//! PC16550D / NS16550D UART register map and baud-rate math.
//!
//! Primary reference:
//! - National Semiconductor / Texas Instruments PC16550D Universal Asynchronous
//!   Receiver/Transmitter with FIFOs Datasheet (SNLS378B), Section 8 ("Register Summary", Table 1).

/// Standard IBM PC COM1 base I/O port address.
pub const COM1_BASE: u16 = 0x3F8;

/// Base clock divided by 16 for standard PC UART (1.8432 MHz / 16 = 115,200 Hz).
pub const UART_MAX_BAUD: u32 = 115_200;

/// Register byte offsets from the UART base I/O port (PC16550D Table 1).
pub mod offset {
    /// Receiver Buffer (read, DLAB=0) / Transmitter Holding (write, DLAB=0) / Divisor Latch LSB (DLAB=1).
    pub const DATA_OR_DLL: u16 = 0;
    /// Interrupt Enable Register (DLAB=0) / Divisor Latch MSB (DLAB=1).
    pub const IER_OR_DLM: u16 = 1;
    /// Interrupt Identification (read) / FIFO Control Register (write).
    pub const IIR_OR_FCR: u16 = 2;
    /// Line Control Register.
    pub const LCR: u16 = 3;
    /// Modem Control Register.
    pub const MCR: u16 = 4;
    /// Line Status Register (read-only).
    pub const LSR: u16 = 5;
    /// Modem Status Register (read-only).
    pub const MSR: u16 = 6;
    /// Scratchpad Register.
    pub const SCR: u16 = 7;
}

/// Line Control Register (`LCR`, offset +3) bit masks.
pub mod lcr {
    /// 8 data bits, no parity, 1 stop bit (`8N1`).
    pub const DATA_8N1: u8 = 0b0000_0011;
    /// Divisor Latch Access Bit (bit 7): switches offsets +0/+1 to DLL/DLM.
    pub const DLAB: u8 = 1 << 7;
}

/// FIFO Control Register (`FCR`, offset +2 write-only) bit masks.
pub mod fcr {
    /// Enable RX/TX FIFOs, clear both FIFOs, 14-byte RX trigger level (`0xC7`).
    pub const ENABLE_CLEAR_14B: u8 = 0b1100_0111;
}

/// Modem Control Register (`MCR`, offset +4) bit masks.
pub mod mcr {
    pub const DTR: u8 = 1 << 0;
    pub const RTS: u8 = 1 << 1;
    pub const OUT1: u8 = 1 << 2;
    pub const OUT2: u8 = 1 << 3;
    pub const LOOPBACK: u8 = 1 << 4;

    /// Normal operational mode: DTR + RTS + OUT2 (required on PC ISA for IRQ routing).
    pub const NORMAL: u8 = DTR | RTS | OUT2;
    /// Diagnostic loopback self-test mode.
    pub const SELF_TEST: u8 = RTS | OUT1 | OUT2 | LOOPBACK;
}

/// Line Status Register (`LSR`, offset +5 read-only) bit masks.
pub mod lsr {
    /// Bit 0: Data Ready (RX FIFO contains at least one byte).
    pub const DATA_READY: u8 = 1 << 0;
    /// Bit 5: Transmitter Holding Register Empty (`THRE`), ready to accept next TX byte.
    pub const THRE: u8 = 1 << 5;
    /// Bit 6: Transmitter Empty (`TEMT`), both THR and shift register are empty.
    pub const TEMT: u8 = 1 << 6;
}

/// Compute the 16-bit baud divisor (`(dll, dlm)`) for a target baud rate.
///
/// Returns `None` if `baud == 0`, `baud > UART_MAX_BAUD`, or the divisor does not fit in `u16`.
pub const fn baud_divisor(baud: u32) -> Option<(u8, u8)> {
    if baud == 0 || baud > UART_MAX_BAUD {
        return None;
    }
    let div = UART_MAX_BAUD / baud;
    if div == 0 || div > u16::MAX as u32 {
        return None;
    }
    let d = div as u16;
    Some(((d & 0xFF) as u8, (d >> 8) as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baud_divisors_match_pc16550d_table() {
        assert_eq!(baud_divisor(115_200), Some((1, 0)));
        assert_eq!(baud_divisor(38_400), Some((3, 0)));
        assert_eq!(baud_divisor(9_600), Some((12, 0)));
        assert_eq!(baud_divisor(300), Some((0x80, 0x01))); // 384 = 0x0180
        assert_eq!(baud_divisor(0), None);
        assert_eq!(baud_divisor(230_400), None);
    }

    #[test]
    fn register_bitmasks_match_datasheet() {
        assert_eq!(COM1_BASE, 0x3F8);
        assert_eq!(lcr::DATA_8N1, 0x03);
        assert_eq!(lcr::DLAB, 0x80);
        assert_eq!(fcr::ENABLE_CLEAR_14B, 0xC7);
        assert_eq!(mcr::NORMAL, 0x0B);
        assert_eq!(mcr::SELF_TEST, 0x1E);
        assert_eq!(lsr::THRE, 0x20);
        assert_eq!(lsr::TEMT, 0x40);
    }
}
