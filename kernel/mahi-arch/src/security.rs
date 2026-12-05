//! CPU architectural security feature detection and control-register hardening bitmasks.
//!
//! Primary references:
//! - Intel® 64 and IA-32 Architectures Software Developer's Manual (SDM):
//!   - Vol. 2A `CPUID` instruction:
//!     - Leaf `0x0000_0007`, Sub-leaf 0, `EBX` bit 7 = SMEP, bit 20 = SMAP
//!     - Leaf `0x8000_0001`, `EDX` bit 20 = Execute Disable (`NX` / `XD`)
//!   - Vol. 3A Section 2.5 (Control Registers):
//!     - `CR0.WP` (bit 16): Write Protect — prevents Ring 0 writes to read-only pages
//!     - `CR4.SMEP` (bit 20): Supervisor Mode Execution Prevention
//!     - `CR4.SMAP` (bit 21): Supervisor Mode Access Prevention
//!   - Vol. 3A Section 2.2.1 / Vol. 4 Table 2-2:
//!     - `IA32_EFER` MSR (`0xC000_0080`), bit 11 = `NXE` (Execute Disable Bit Enable)

/// `IA32_EFER` Model-Specific Register address (Intel SDM Vol. 4 Table 2-2).
pub const IA32_EFER_MSR: u32 = 0xC000_0080;

/// Control register and MSR bit definitions.
pub mod bits {
    /// `CR0.WP` (bit 16): Supervisor write protection for read-only pages.
    pub const CR0_WP: u64 = 1 << 16;
    /// `CR4.SMEP` (bit 20): Supervisor Mode Execution Prevention.
    pub const CR4_SMEP: u64 = 1 << 20;
    /// `CR4.SMAP` (bit 21): Supervisor Mode Access Prevention.
    pub const CR4_SMAP: u64 = 1 << 21;
    /// `IA32_EFER.NXE` (bit 11): Enable NX bit in page-table entries.
    pub const EFER_NXE: u64 = 1 << 11;

    /// `CPUID.(EAX=07H, ECX=0H):EBX` bit 7 = SMEP supported.
    pub const CPUID_7_0_EBX_SMEP: u32 = 1 << 7;
    /// `CPUID.(EAX=07H, ECX=0H):EBX` bit 20 = SMAP supported.
    pub const CPUID_7_0_EBX_SMAP: u32 = 1 << 20;
    /// `CPUID.(EAX=80000001H):EDX` bit 20 = NX/XD supported.
    pub const CPUID_EXT1_EDX_NX: u32 = 1 << 20;
}

/// Decoded CPU security feature capabilities from CPUID.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CpuSecurityFeatures {
    pub nx: bool,
    pub smep: bool,
    pub smap: bool,
}

impl CpuSecurityFeatures {
    /// Decode security feature support from raw CPUID outputs.
    pub const fn from_cpuid(
        max_basic_leaf: u32,
        leaf7_ebx: u32,
        max_ext_leaf: u32,
        ext1_edx: u32,
    ) -> Self {
        let smep = max_basic_leaf >= 7 && (leaf7_ebx & bits::CPUID_7_0_EBX_SMEP) != 0;
        let smap = max_basic_leaf >= 7 && (leaf7_ebx & bits::CPUID_7_0_EBX_SMAP) != 0;
        let nx = max_ext_leaf >= 0x8000_0001 && (ext1_edx & bits::CPUID_EXT1_EDX_NX) != 0;
        Self { nx, smep, smap }
    }
}

/// Desired hardened control-register values computed purely from current values + features.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HardeningPlan {
    pub new_cr0: u64,
    pub new_cr4: u64,
    pub new_efer: u64,
    pub wp_enabled: bool,
    pub nxe_enabled: bool,
    pub smep_enabled: bool,
    pub smap_enabled: bool,
}

/// Compute hardened `CR0`, `CR4`, and `IA32_EFER` values without setting unsupported bits.
pub const fn plan_hardening(
    current_cr0: u64,
    current_cr4: u64,
    current_efer: u64,
    features: CpuSecurityFeatures,
) -> HardeningPlan {
    let new_cr0 = current_cr0 | bits::CR0_WP;

    let mut new_cr4 = current_cr4;
    if features.smep {
        new_cr4 |= bits::CR4_SMEP;
    }
    if features.smap {
        new_cr4 |= bits::CR4_SMAP;
    }

    let mut new_efer = current_efer;
    if features.nx {
        new_efer |= bits::EFER_NXE;
    }

    HardeningPlan {
        new_cr0,
        new_cr4,
        new_efer,
        wp_enabled: (new_cr0 & bits::CR0_WP) != 0,
        nxe_enabled: (new_efer & bits::EFER_NXE) != 0,
        smep_enabled: (new_cr4 & bits::CR4_SMEP) != 0,
        smap_enabled: (new_cr4 & bits::CR4_SMAP) != 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_cpuid_and_only_enables_supported_mitigations() {
        let full = CpuSecurityFeatures::from_cpuid(
            0x16,
            bits::CPUID_7_0_EBX_SMEP | bits::CPUID_7_0_EBX_SMAP,
            0x8000_0008,
            bits::CPUID_EXT1_EDX_NX,
        );
        assert!(full.nx && full.smep && full.smap);

        let plan = plan_hardening(0x8000_0001, 0x20, 0x500, full);
        assert_eq!(plan.new_cr0, 0x8000_0001 | bits::CR0_WP);
        assert_eq!(plan.new_cr4, 0x20 | bits::CR4_SMEP | bits::CR4_SMAP);
        assert_eq!(plan.new_efer, 0x500 | bits::EFER_NXE);
        assert!(plan.wp_enabled && plan.nxe_enabled && plan.smep_enabled && plan.smap_enabled);

        // Older CPU without leaf 7 or NX must not set unsupported bits (would #GP).
        let legacy = CpuSecurityFeatures::from_cpuid(0x04, u32::MAX, 0x8000_0000, u32::MAX);
        assert!(!legacy.nx && !legacy.smep && !legacy.smap);

        let legacy_plan = plan_hardening(0x8000_0001, 0x20, 0x500, legacy);
        assert_eq!(legacy_plan.new_cr0, 0x8000_0001 | bits::CR0_WP);
        assert_eq!(legacy_plan.new_cr4, 0x20);
        assert_eq!(legacy_plan.new_efer, 0x500);
        assert!(legacy_plan.wp_enabled);
        assert!(!legacy_plan.nxe_enabled && !legacy_plan.smep_enabled && !legacy_plan.smap_enabled);
    }
}
