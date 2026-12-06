//! Pure `#![forbid(unsafe_code)]` x86_64 Local APIC, I/O APIC, 8259A PIC, and 8254 PIT
//! register layouts, bitfield encoders/decoders, and timer calibration math.
//!
//! Primary references:
//! - Intel SDM Vol. 3A, Chapter 10 (Advanced Programmable Interrupt Controller):
//!   - Section 10.4.4, Figure 10-5 (`IA32_APIC_BASE` MSR `0x1B`)
//!   - Table 10-1 (Local APIC Register Address Map)
//!   - Section 10.5.1, Figure 10-8 (Local Vector Table — LVT Timer Register `0x320`)
//!   - Section 10.5.4, Figure 10-10 (Divide Configuration Register `0x3E0`)
//!   - Section 10.8.5 (EOI Register `0x0B0`)
//!   - Section 10.9, Figure 10-23 (Spurious-Interrupt Vector Register `0x0F0`)
//! - Intel 82093AA I/O APIC Datasheet, Sections 3.0–3.2 (`IOREGSEL`, `IOWIN`, `IOAPICID`, `IOAPICVER`, `IOREDTBL`)
//! - Intel 8259A Programmable Interrupt Controller Datasheet (ICW1–ICW4 & OCW1)
//! - Intel 8254 Programmable Interval Timer Datasheet (base oscillator `1_193_182 Hz`, Channel 2 gate port `0x61`)

/// Architectural `IA32_APIC_BASE` MSR number (Intel SDM Vol. 3A §10.4.4).
pub const IA32_APIC_BASE_MSR: u32 = 0x1B;
/// `IA32_APIC_BASE` bit 8: Bootstrap Processor (BSP) flag.
pub const IA32_APIC_BASE_BSP: u64 = 1 << 8;
/// `IA32_APIC_BASE` bit 10: Enable x2APIC mode.
pub const IA32_APIC_BASE_X2APIC: u64 = 1 << 10;
/// `IA32_APIC_BASE` bit 11: APIC Global Enable.
pub const IA32_APIC_BASE_ENABLE: u64 = 1 << 11;
/// `IA32_APIC_BASE` bits 12..51: 4 KiB-aligned Local APIC physical base address mask.
pub const IA32_APIC_BASE_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Hardware interrupt vectors assigned by Mahi Kernel Stage 3 (above CPU exceptions `0..=31`).
pub mod vectors {
    /// Periodic LAPIC timer IRQ vector (`0x20` = 32).
    pub const LAPIC_TIMER: u8 = 0x20;
    /// Software interrupt vector for cooperative kernel thread `yield_now()` (`0x81` = 129).
    pub const COOP_YIELD: u8 = 0x81;
    /// Software interrupt vector for kernel thread termination (`0x82` = 130).
    pub const THREAD_EXIT: u8 = 0x82;
    /// LAPIC Spurious Interrupt Vector (`0xFF` = 255; low 4 bits all-1s per Intel SDM §10.9).
    pub const LAPIC_SPURIOUS: u8 = 0xFF;
}

/// Local APIC MMIO register offsets (Intel SDM Vol. 3A Table 10-1).
pub mod lapic_reg {
    pub const ID: usize = 0x020;
    pub const VERSION: usize = 0x030;
    pub const TPR: usize = 0x080;
    pub const EOI: usize = 0x0B0;
    pub const SVR: usize = 0x0F0;
    pub const ESR: usize = 0x280;
    pub const LVT_TIMER: usize = 0x320;
    pub const LVT_LINT0: usize = 0x350;
    pub const LVT_LINT1: usize = 0x360;
    pub const LVT_ERROR: usize = 0x370;
    pub const TIMER_INIT_COUNT: usize = 0x380;
    pub const TIMER_CURR_COUNT: usize = 0x390;
    pub const TIMER_DIVIDE_CFG: usize = 0x3E0;
}

/// Local APIC SVR APIC Software Enable bit (bit 8, Intel SDM Vol. 3A Figure 10-23).
pub const LAPIC_SVR_ENABLE: u32 = 1 << 8;

/// LVT entry mask bit (bit 16, Intel SDM Vol. 3A Figure 10-8).
pub const LAPIC_LVT_MASKED: u32 = 1 << 16;

/// LAPIC Timer operating modes (Intel SDM Vol. 3A §10.5.4, LVT Timer bits 18:17).
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LapicTimerMode {
    OneShot = 0b00 << 17,
    Periodic = 0b01 << 17,
}

/// LAPIC Timer Divide Configuration encodings (Intel SDM Vol. 3A Figure 10-10).
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LapicTimerDivide {
    By1 = 0b1011,
    By2 = 0b0000,
    By4 = 0b0001,
    By8 = 0b0010,
    By16 = 0b0011,
    By32 = 0b1000,
    By64 = 0b1001,
    By128 = 0b1010,
}

/// Encode the Local APIC Spurious-Interrupt Vector Register (`SVR`, offset `0x0F0`).
pub const fn encode_lapic_svr(spurious_vector: u8, enable: bool) -> u32 {
    (spurious_vector as u32) | if enable { LAPIC_SVR_ENABLE } else { 0 }
}

/// Encode the Local APIC LVT Timer Register (offset `0x320`, Intel SDM Vol. 3A Figure 10-8).
pub const fn encode_lvt_timer(vector: u8, mode: LapicTimerMode, masked: bool) -> u32 {
    (vector as u32) | (mode as u32) | if masked { LAPIC_LVT_MASKED } else { 0 }
}

/// Decode xAPIC ID from `LAPIC_ID` register (`bits 31:24`, Intel SDM Vol. 3A §10.4.6).
pub const fn decode_lapic_id(raw: u32) -> u8 {
    (raw >> 24) as u8
}

/// Decode `(version, max_lvt_entries)` from `LAPIC_VERSION` register (`0x030`).
pub const fn decode_lapic_version(raw: u32) -> (u8, u8) {
    let version = (raw & 0xFF) as u8;
    let max_lvt = (((raw >> 16) & 0xFF) as u8).saturating_add(1);
    (version, max_lvt)
}

/// Compute `IA32_APIC_BASE` MSR value enabling xAPIC MMIO mode at `phys_base` (preserving BSP bit).
pub const fn encode_apic_base_xapic(cur_msr: u64, phys_base: u64) -> u64 {
    let bsp = cur_msr & IA32_APIC_BASE_BSP;
    (phys_base & IA32_APIC_BASE_ADDR_MASK) | IA32_APIC_BASE_ENABLE | bsp
}

/// I/O APIC MMIO indirect register offsets and register indices (Intel 82093AA §3.0–§3.2).
pub mod ioapic_reg {
    pub const IOREGSEL: usize = 0x00;
    pub const IOWIN: usize = 0x10;
    pub const ID: u32 = 0x00;
    pub const VER: u32 = 0x01;
    pub const REDTBL_BASE: u32 = 0x10;
    /// Bit 16 of IOREDTBL low dword: Interrupt Mask (`1` = masked).
    pub const REDIR_MASKED: u32 = 1 << 16;

    pub const fn redir_low_index(irq: u8) -> u32 {
        REDTBL_BASE + (irq as u32) * 2
    }

    pub const fn redir_high_index(irq: u8) -> u32 {
        REDTBL_BASE + (irq as u32) * 2 + 1
    }
}

/// Decode `(version, redirection_entry_count)` from `IOAPICVER` (Intel 82093AA §3.2.2).
pub const fn decode_ioapic_version(raw: u32) -> (u8, u8) {
    let version = (raw & 0xFF) as u8;
    let max_redir = ((raw >> 16) & 0xFF) as u8;
    (version, max_redir.saturating_add(1))
}

/// Decode 4-bit I/O APIC ID from `IOAPICID` (`bits 27:24`, Intel 82093AA §3.2.1).
pub const fn decode_ioapic_id(raw: u32) -> u8 {
    ((raw >> 24) & 0x0F) as u8
}

/// Legacy dual 8259A PIC I/O ports & ICW constants (used only to remap & mask all IRQs).
pub mod pic8259 {
    pub const MASTER_CMD: u16 = 0x20;
    pub const MASTER_DATA: u16 = 0x21;
    pub const SLAVE_CMD: u16 = 0xA0;
    pub const SLAVE_DATA: u16 = 0xA1;
    pub const ICW1_INIT_ICW4: u8 = 0x11;
    pub const ICW4_8086: u8 = 0x01;
    pub const MASK_ALL: u8 = 0xFF;
}

/// Intel 8254 PIT constants for Channel 2 reference calibration (`1_193_182 Hz`).
pub mod pit {
    pub const BASE_HZ: u64 = 1_193_182;
    pub const CH2_DATA_PORT: u16 = 0x42;
    pub const MODE_CMD_PORT: u16 = 0x43;
    /// System Control Port B: bit 0 = Ch2 Gate, bit 1 = Speaker enable, bit 5 = Ch2 Output (OUT2).
    pub const PORT_B: u16 = 0x61;
    /// Command: Channel 2 (`10`), lobyte/hibyte (`11`), Mode 0 interrupt-on-terminal-count (`000`), binary (`0`).
    pub const CMD_CH2_MODE0_LOHI: u8 = 0b10_11_000_0;
    pub const PORT_B_CH2_GATE: u8 = 1 << 0;
    pub const PORT_B_SPEAKER_EN: u8 = 1 << 1;
    pub const PORT_B_CH2_OUT: u8 = 1 << 5;

    /// Compute the 16-bit PIT reload count for a calibration window of `window_ms` milliseconds
    /// (`1..=50` ms fits safely in `u16` since `50 ms * 1193.182 = 59_659 <= 65_535`).
    pub const fn reload_for_ms(window_ms: u32) -> Option<u16> {
        if window_ms == 0 || window_ms > 50 {
            return None;
        }
        let ticks = (BASE_HZ * (window_ms as u64) + 500) / 1000;
        if ticks == 0 || ticks > u16::MAX as u64 {
            None
        } else {
            Some(ticks as u16)
        }
    }
}

/// Minimum/maximum safe LAPIC periodic initial count bounds (guards against extreme TCG jitter).
pub const MIN_LAPIC_INITIAL_COUNT: u32 = 10_000;
pub const MAX_LAPIC_INITIAL_COUNT: u32 = 100_000_000;

/// Compute the LAPIC periodic `TIMER_INIT_COUNT` for `target_hz` given `elapsed_ticks`
/// observed during a `window_ms` millisecond PIT calibration window.
pub const fn calibrate_lapic_initial_count(
    elapsed_ticks: u32,
    window_ms: u32,
    target_hz: u32,
) -> Option<u32> {
    if elapsed_ticks == 0 || window_ms == 0 || target_hz == 0 {
        return None;
    }
    // ticks_per_sec = elapsed_ticks * 1000 / window_ms
    // initial_count = ticks_per_sec / target_hz
    let numerator = (elapsed_ticks as u64) * 1000;
    let denom = (window_ms as u64) * (target_hz as u64);
    let raw = numerator / denom;
    if raw < MIN_LAPIC_INITIAL_COUNT as u64 {
        Some(MIN_LAPIC_INITIAL_COUNT)
    } else if raw > MAX_LAPIC_INITIAL_COUNT as u64 {
        Some(MAX_LAPIC_INITIAL_COUNT)
    } else {
        Some(raw as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_lapic_and_ioapic_registers_per_intel_sdm() {
        assert_eq!(encode_lapic_svr(vectors::LAPIC_SPURIOUS, true), 0x0000_01FF);
        assert_eq!(
            encode_lvt_timer(vectors::LAPIC_TIMER, LapicTimerMode::Periodic, false),
            0x0002_0020
        );
        assert_eq!(
            encode_lvt_timer(vectors::LAPIC_TIMER, LapicTimerMode::OneShot, true),
            0x0001_0020
        );
        assert_eq!(decode_lapic_id(0x0300_0000), 3);
        assert_eq!(decode_lapic_version(0x0005_0014), (0x14, 6));
        assert_eq!(decode_ioapic_id(0x0200_0000), 2);
        assert_eq!(decode_ioapic_version(0x0017_0011), (0x11, 24));
        assert_eq!(ioapic_reg::redir_low_index(0), 0x10);
        assert_eq!(ioapic_reg::redir_high_index(23), 0x3F);

        // Enabling xAPIC preserves BSP bit and clears x2APIC bit
        let msr = encode_apic_base_xapic(IA32_APIC_BASE_BSP | IA32_APIC_BASE_X2APIC, 0xFEE0_0000);
        assert_eq!(msr, 0xFEE0_0900);
    }

    #[test]
    fn pit_reload_and_lapic_calibration_math() {
        // 10 ms at 1_193_182 Hz = 11_932 ticks
        assert_eq!(pit::reload_for_ms(10), Some(11_932));
        assert_eq!(pit::reload_for_ms(0), None);
        assert_eq!(pit::reload_for_ms(51), None);

        // If 625_000 LAPIC ticks elapsed in 10 ms (= 62.5 MHz after /16), 100 Hz => 625_000
        assert_eq!(calibrate_lapic_initial_count(625_000, 10, 100), Some(625_000));
        // 200 Hz => half the initial count
        assert_eq!(calibrate_lapic_initial_count(625_000, 10, 200), Some(312_500));
        // Clamps tiny non-zero jitter safely
        assert_eq!(calibrate_lapic_initial_count(50, 10, 100), Some(MIN_LAPIC_INITIAL_COUNT));
        assert_eq!(calibrate_lapic_initial_count(0, 10, 100), None);
    }
}
