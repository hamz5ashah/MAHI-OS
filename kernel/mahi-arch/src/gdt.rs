//! 64-bit GDT and TSS descriptor builders for x86_64 IA-32e mode.
//!
//! Primary references:
//! - Intel® 64 and IA-32 Architectures Software Developer's Manual (SDM), Volume 3A:
//!   - Section 3.4.2 (Segment Selectors, Figure 3-6)
//!   - Section 3.4.5 (Segment Descriptors, Figure 3-8)
//!   - Section 3.5.1 (Segment Descriptor Tables, Figure 3-11: `LGDT`/`SGDT` pseudo-descriptor)
//!   - Section 7.2.3 (TSS Descriptor in 64-bit Mode, Figure 7-4)
//!   - Section 8.7 (Task Management in 64-bit Mode, Figure 8-11: 64-bit TSS format)

use core::mem::size_of;

/// Descriptor Table Pointer (`GDTR` / `IDTR` operand for `LGDT` / `LIDT`).
///
/// Intel SDM Vol. 3A Figure 3-11: 2-byte limit (size - 1) followed immediately by
/// an 8-byte 64-bit linear base address (10 bytes total, packed).
#[repr(C, packed)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DescriptorTablePointer {
    pub limit: u16,
    pub base: u64,
}

/// x86_64 Segment Selector (Intel SDM Vol. 3A Section 3.4.2, Figure 3-6).
///
/// Bits 15..3 = Descriptor index, Bit 2 = TI (0 = GDT), Bits 1..0 = RPL (0..3).
#[repr(transparent)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SegmentSelector(pub u16);

impl SegmentSelector {
    pub const fn new(index: u16, rpl: u16) -> Self {
        Self((index << 3) | (rpl & 0b11))
    }

    pub const fn raw(self) -> u16 {
        self.0
    }
}

/// Fixed GDT selector layout for Mahi Kernel.
///
/// Note on ordering: User Data (`0x18 | 3`) precedes User Code (`0x20 | 3`) to align
/// with `STAR`/`SYSRET` selector arithmetic (Intel SDM Vol. 2B `SYSRET`) when Stage 4
/// introduces Ring 3 processes.
pub mod selectors {
    use super::SegmentSelector;

    pub const NULL: SegmentSelector = SegmentSelector::new(0, 0); // 0x00
    pub const KERNEL_CODE: SegmentSelector = SegmentSelector::new(1, 0); // 0x08
    pub const KERNEL_DATA: SegmentSelector = SegmentSelector::new(2, 0); // 0x10
    pub const USER_DATA: SegmentSelector = SegmentSelector::new(3, 3); // 0x1B
    pub const USER_CODE: SegmentSelector = SegmentSelector::new(4, 3); // 0x23
    pub const TSS: SegmentSelector = SegmentSelector::new(5, 0); // 0x28 (occupies slots 5 & 6)
}

/// 64-bit Task-State Segment (Intel SDM Vol. 3A Section 8.7, Figure 8-11).
///
/// Packed because `rsp[0]` starts at offset `0x04` and `ist[0]` starts at offset `0x24`.
/// Total size is strictly 104 bytes (`0x68`).
#[repr(C, packed)]
#[derive(Copy, Clone)]
pub struct Tss64 {
    pub reserved0: u32,
    pub rsp: [u64; 3],
    pub reserved1: u64,
    pub ist: [u64; 7],
    pub reserved2: u64,
    pub reserved3: u16,
    pub iomap_base: u16,
}

impl Tss64 {
    /// IST index (1-based) reserved for Double Fault (#DF, vector 8) handler stack.
    pub const DOUBLE_FAULT_IST_INDEX: u8 = 1;

    /// Construct a zeroed 64-bit TSS with `iomap_base = sizeof(Tss64)` (no I/O port permissions).
    pub const fn new() -> Self {
        Self {
            reserved0: 0,
            rsp: [0; 3],
            reserved1: 0,
            ist: [0; 7],
            reserved2: 0,
            reserved3: 0,
            iomap_base: size_of::<Self>() as u16,
        }
    }

    /// Set the Ring-0 privilege-level stack pointer (`TSS.RSP0`, Intel SDM Vol. 3A §8.7 Fig. 8-11).
    ///
    /// Hardware loads `RSP0` automatically whenever an interrupt or exception transitions from
    /// CPL=3 (user mode) to CPL=0 (kernel mode). Must be non-zero and 16-byte aligned.
    pub fn set_rsp0(&mut self, stack_top: u64) -> bool {
        if stack_top == 0 || (stack_top & 0xF) != 0 {
            return false;
        }
        self.rsp[0] = stack_top;
        true
    }

    /// Set the top-of-stack address for a 1-based IST entry (`1..=7`).
    ///
    /// Intel SDM Vol. 3A Section 6.14.5 requires IST stacks to be 16-byte aligned.
    pub fn set_ist(&mut self, ist_index: u8, stack_top: u64) -> bool {
        if !(1..=7).contains(&ist_index) || (stack_top & 0xF) != 0 {
            return false;
        }
        self.ist[(ist_index - 1) as usize] = stack_top;
        true
    }
}

/// Encode a standard 64-bit Code or Data GDT descriptor (Intel SDM Vol. 3A Figure 3-8).
///
/// Access byte (bits 47..40):
/// - Bit 47 (`P`): Present = 1
/// - Bits 46..45 (`DPL`): 0 (kernel) or 3 (user)
/// - Bit 44 (`S`): 1 (code/data segment)
/// - Bits 43..40 (`Type`): `0xA` (Execute/Read code) or `0x2` (Read/Write data)
///
/// Flags nibble (bits 55..52):
/// - Bit 53 (`L`): 1 for 64-bit code segment, 0 for data segment
/// - Bit 54 (`D/B`): 0 for 64-bit code segment (required when `L = 1`)
pub const fn encode_code_segment(dpl: u8) -> u64 {
    let access: u64 = (1 << 7) | (((dpl as u64) & 0b11) << 5) | (1 << 4) | 0xA;
    let flags: u64 = 1 << 1; // L = 1, D = 0, G = 0
    (access << 40) | (flags << 52)
}

pub const fn encode_data_segment(dpl: u8) -> u64 {
    let access: u64 = (1 << 7) | (((dpl as u64) & 0b11) << 5) | (1 << 4) | 0x2;
    access << 40
}

/// Encode a 16-byte 64-bit Available TSS system descriptor (Intel SDM Vol. 3A Figure 7-4).
///
/// Returns `(low_qword, high_qword)` occupying two consecutive 8-byte GDT slots.
/// - Type = `0x9` (Available 64-bit TSS), S = `0`, DPL = `0`, P = `1` => access byte `0x89`.
pub const fn encode_tss_descriptor(base: u64, limit: u32) -> (u64, u64) {
    let limit_low = (limit as u64) & 0xFFFF;
    let limit_high = ((limit as u64) >> 16) & 0xF;

    let base_0_23 = base & 0x00FF_FFFF;
    let base_24_31 = (base >> 24) & 0xFF;
    let base_32_63 = base >> 32;

    let access: u64 = 0x89; // P=1, DPL=0, S=0, Type=0x9 (Available 64-bit TSS)

    let low = limit_low
        | (base_0_23 << 16)
        | (access << 40)
        | (limit_high << 48)
        | (base_24_31 << 56);

    let high = base_32_63;
    (low, high)
}

/// Static 7-slot GDT (5 standard descriptors + 1 two-slot 64-bit TSS descriptor = 56 bytes).
///
/// Intel SDM Vol. 3A Section 3.5.1 recommends 8-byte alignment for GDT base addresses.
#[repr(C, align(8))]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GdtTable {
    pub entries: [u64; 7],
}

impl GdtTable {
    pub const fn new() -> Self {
        Self {
            entries: [
                0,                      // 0x00: Null descriptor (required)
                encode_code_segment(0), // 0x08: Kernel 64-bit code
                encode_data_segment(0), // 0x10: Kernel data
                encode_data_segment(3), // 0x18: User data (RPL=3 -> 0x1B)
                encode_code_segment(3), // 0x20: User 64-bit code (RPL=3 -> 0x23)
                0,                      // 0x28: TSS low qword
                0,                      // 0x30: TSS high qword
            ],
        }
    }

    /// Populate slots 5 and 6 with the 64-bit TSS descriptor pointing at `tss_base`.
    pub fn set_tss(&mut self, tss_base: u64) {
        let limit = (size_of::<Tss64>() - 1) as u32;
        let (low, high) = encode_tss_descriptor(tss_base, limit);
        self.entries[5] = low;
        self.entries[6] = high;
    }

    /// Build the 10-byte `GDTR` pseudo-descriptor operand for `lgdt`.
    pub fn pointer(&self) -> DescriptorTablePointer {
        DescriptorTablePointer {
            limit: (size_of::<[u64; 7]>() - 1) as u16,
            base: self as *const Self as u64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{offset_of, size_of};

    #[test]
    fn tss64_matches_intel_sdm_figure_8_11() {
        assert_eq!(size_of::<Tss64>(), 104);
        assert_eq!(offset_of!(Tss64, reserved0), 0x00);
        assert_eq!(offset_of!(Tss64, rsp), 0x04);
        assert_eq!(offset_of!(Tss64, reserved1), 0x1C);
        assert_eq!(offset_of!(Tss64, ist), 0x24);
        assert_eq!(offset_of!(Tss64, reserved2), 0x5C);
        assert_eq!(offset_of!(Tss64, reserved3), 0x64);
        assert_eq!(offset_of!(Tss64, iomap_base), 0x66);

        let mut tss = Tss64::new();
        let iomap = { tss.iomap_base };
        assert_eq!(iomap, 104);

        // Unaligned IST stack must be rejected.
        assert!(!tss.set_ist(1, 0x1008));
        // Invalid IST index 0 or 8 must be rejected.
        assert!(!tss.set_ist(0, 0x1000));
        assert!(!tss.set_ist(8, 0x1000));
        // Valid 16-byte aligned IST1 stack succeeds.
        assert!(tss.set_ist(1, 0xFFFF_8000_0010_0000));
        let ist1 = { tss.ist[0] };
        assert_eq!(ist1, 0xFFFF_8000_0010_0000);

        // RSP0 rejects null and unaligned stacks, accepts 16-byte aligned stack.
        assert!(!tss.set_rsp0(0));
        assert!(!tss.set_rsp0(0xFFFF_9000_0001_0008));
        assert!(tss.set_rsp0(0xFFFF_9000_0001_1000));
        let rsp0 = { tss.rsp[0] };
        assert_eq!(rsp0, 0xFFFF_9000_0001_1000);
    }

    #[test]
    fn gdt_code_data_and_tss_descriptors_encode_correctly() {
        assert_eq!(size_of::<DescriptorTablePointer>(), 10);
        assert_eq!(size_of::<GdtTable>(), 56);

        // Kernel CS: P=1, DPL=0, S=1, Type=0xA, L=1, D=0
        let kcs = encode_code_segment(0);
        assert_eq!((kcs >> 40) & 0xFF, 0x9A);
        assert_eq!((kcs >> 52) & 0xF, 0x2);

        // User CS: P=1, DPL=3, S=1, Type=0xA, L=1, D=0
        let ucs = encode_code_segment(3);
        assert_eq!((ucs >> 40) & 0xFF, 0xFA);
        assert_eq!((ucs >> 52) & 0xF, 0x2);

        // Kernel DS: P=1, DPL=0, S=1, Type=0x2
        let kds = encode_data_segment(0);
        assert_eq!((kds >> 40) & 0xFF, 0x92);

        // TSS encoding preserves all 64 address bits and limit=103 (0x67).
        let base = 0xFFFF_8012_3456_7890u64;
        let (low, high) = encode_tss_descriptor(base, 0x67);
        assert_eq!(low & 0xFFFF, 0x67);
        assert_eq!((low >> 16) & 0x00FF_FFFF, 0x56_7890);
        assert_eq!((low >> 40) & 0xFF, 0x89);
        assert_eq!((low >> 48) & 0xF, 0x0);
        assert_eq!((low >> 56) & 0xFF, 0x34);
        assert_eq!(high, 0xFFFF_8012);

        // Verify selectors
        assert_eq!(selectors::KERNEL_CODE.raw(), 0x08);
        assert_eq!(selectors::KERNEL_DATA.raw(), 0x10);
        assert_eq!(selectors::USER_DATA.raw(), 0x1B);
        assert_eq!(selectors::USER_CODE.raw(), 0x23);
        assert_eq!(selectors::TSS.raw(), 0x28);
    }
}
