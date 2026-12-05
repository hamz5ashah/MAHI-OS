//! 64-bit Interrupt Descriptor Table (IDT) gate descriptor builders.
//!
//! Primary references:
//! - Intel® 64 and IA-32 Architectures Software Developer's Manual (SDM), Volume 3A:
//!   - Section 6.14.1 (64-Bit Mode IDT, Figure 6-8: 16-byte Interrupt/Trap Gate Descriptor)
//!   - Table 6-1 (Protected-Mode Exceptions and Interrupts, vectors 0..31)

use core::mem::size_of;

use crate::gdt::{DescriptorTablePointer, SegmentSelector};

/// 64-bit IDT Gate Type (Intel SDM Vol. 3A Section 6.14.1).
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GateType {
    /// 64-bit Interrupt Gate (`0xE`): clears `RFLAGS.IF` on entry.
    Interrupt = 0xE,
    /// 64-bit Trap Gate (`0xF`): preserves `RFLAGS.IF` on entry.
    Trap = 0xF,
}

/// 16-byte 64-bit IDT Gate Descriptor (Intel SDM Vol. 3A Figure 6-8).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct IdtEntry {
    pub offset_low: u16,
    pub selector: u16,
    pub ist: u8,
    pub type_attr: u8,
    pub offset_mid: u16,
    pub offset_high: u32,
    pub reserved: u32,
}

impl IdtEntry {
    pub const fn missing() -> Self {
        Self {
            offset_low: 0,
            selector: 0,
            ist: 0,
            type_attr: 0,
            offset_mid: 0,
            offset_high: 0,
            reserved: 0,
        }
    }

    /// Encode a Present 64-bit IDT gate targeting `handler_addr`.
    ///
    /// - `ist`: 0 to use current/RSP0 stack, or `1..=7` to switch via TSS IST.
    /// - `dpl`: `0` (kernel-only) or `3` (callable from user mode via `INT n`).
    pub const fn new(
        handler_addr: u64,
        selector: SegmentSelector,
        ist: u8,
        gate_type: GateType,
        dpl: u8,
    ) -> Self {
        let type_attr = (1u8 << 7) | ((dpl & 0b11) << 5) | ((gate_type as u8) & 0xF);
        Self {
            offset_low: (handler_addr & 0xFFFF) as u16,
            selector: selector.raw(),
            ist: ist & 0b111,
            type_attr,
            offset_mid: ((handler_addr >> 16) & 0xFFFF) as u16,
            offset_high: (handler_addr >> 32) as u32,
            reserved: 0,
        }
    }

    /// Reconstruct the 64-bit handler address stored in this gate.
    pub const fn handler_addr(&self) -> u64 {
        (self.offset_low as u64)
            | ((self.offset_mid as u64) << 16)
            | ((self.offset_high as u64) << 32)
    }

    pub const fn is_present(&self) -> bool {
        (self.type_attr & 0x80) != 0
    }
}

/// Full 256-entry 64-bit Interrupt Descriptor Table (4096 bytes, 16-byte aligned).
#[repr(C, align(16))]
#[derive(Copy, Clone)]
pub struct IdtTable {
    pub entries: [IdtEntry; 256],
}

impl IdtTable {
    pub const fn new() -> Self {
        Self {
            entries: [IdtEntry::missing(); 256],
        }
    }

    pub fn set_gate(
        &mut self,
        vector: u8,
        handler_addr: u64,
        selector: SegmentSelector,
        ist: u8,
        gate_type: GateType,
        dpl: u8,
    ) {
        self.entries[vector as usize] =
            IdtEntry::new(handler_addr, selector, ist, gate_type, dpl);
    }

    /// Build the 10-byte `IDTR` pseudo-descriptor operand for `lidt`.
    pub fn pointer(&self) -> DescriptorTablePointer {
        DescriptorTablePointer {
            limit: (size_of::<Self>() - 1) as u16,
            base: self as *const Self as u64,
        }
    }
}

/// Returns a human-readable mnemonic for architectural x86_64 exception vectors `0..=31`
/// (Intel SDM Vol. 3A Table 6-1).
pub const fn exception_name(vector: u8) -> &'static str {
    match vector {
        0 => "#DE Divide Error",
        1 => "#DB Debug",
        2 => "NMI Interrupt",
        3 => "#BP Breakpoint",
        4 => "#OF Overflow",
        5 => "#BR BOUND Range Exceeded",
        6 => "#UD Invalid Opcode",
        7 => "#NM Device Not Available",
        8 => "#DF Double Fault",
        9 => "Coprocessor Segment Overrun",
        10 => "#TS Invalid TSS",
        11 => "#NP Segment Not Present",
        12 => "#SS Stack-Segment Fault",
        13 => "#GP General Protection Fault",
        14 => "#PF Page Fault",
        15 => "Reserved (15)",
        16 => "#MF x87 FPU Floating-Point Error",
        17 => "#AC Alignment Check",
        18 => "#MC Machine Check",
        19 => "#XM SIMD Floating-Point Exception",
        20 => "#VE Virtualization Exception",
        21 => "#CP Control Protection Exception",
        22..=27 => "Reserved (22..27)",
        28 => "#HV Hypervisor Injection Exception",
        29 => "#VC VMM Communication Exception",
        30 => "#SX Security Exception",
        31 => "Reserved (31)",
        _ => "External / Software Interrupt",
    }
}

/// Returns `true` for architectural exception vectors that push a hardware error code
/// onto the interrupt stack frame (Intel SDM Vol. 3A Table 6-1).
pub const fn exception_has_error_code(vector: u8) -> bool {
    matches!(vector, 8 | 10 | 11 | 12 | 13 | 14 | 17 | 21 | 29 | 30)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gdt::selectors;
    use core::mem::size_of;

    #[test]
    fn idt_entry_and_table_match_intel_sdm_figure_6_8() {
        assert_eq!(size_of::<IdtEntry>(), 16);
        assert_eq!(size_of::<IdtTable>(), 256 * 16);

        let handler = 0xFFFF_8000_CAFE_BABEu64;
        let entry = IdtEntry::new(handler, selectors::KERNEL_CODE, 1, GateType::Interrupt, 0);

        assert_eq!(entry.offset_low, 0xBABE);
        assert_eq!(entry.offset_mid, 0xCAFE);
        assert_eq!(entry.offset_high, 0xFFFF_8000);
        assert_eq!(entry.selector, 0x08);
        assert_eq!(entry.ist, 1);
        assert_eq!(entry.type_attr, 0x8E); // P=1, DPL=0, Interrupt Gate (0xE)
        assert_eq!(entry.reserved, 0);
        assert_eq!(entry.handler_addr(), handler);
        assert!(entry.is_present());

        let trap = IdtEntry::new(handler, selectors::KERNEL_CODE, 0, GateType::Trap, 3);
        assert_eq!(trap.type_attr, 0xEF); // P=1, DPL=3, Trap Gate (0xF)
    }

    #[test]
    fn error_code_vector_classification_matches_table_6_1() {
        for v in [8, 10, 11, 12, 13, 14, 17, 21, 29, 30] {
            assert!(exception_has_error_code(v), "vector {v} must push error code");
        }
        for v in [0, 1, 2, 3, 4, 5, 6, 7, 16, 18, 19, 20, 32, 255] {
            assert!(!exception_has_error_code(v), "vector {v} must not push error code");
        }
        assert_eq!(exception_name(3), "#BP Breakpoint");
        assert_eq!(exception_name(8), "#DF Double Fault");
        assert_eq!(exception_name(14), "#PF Page Fault");
    }
}
