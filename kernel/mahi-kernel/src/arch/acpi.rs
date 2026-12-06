//! Audited ACPI physical table reader delegating all parsing and checksum validation
//! to `#![forbid(unsafe_code)]` `mahi_arch::acpi`.
//!
//! Primary references:
//! - UEFI 2.10 Section 4.6 (`EFI_CONFIGURATION_TABLE` / `EFI_ACPI_20_TABLE_GUID`)
//! - ACPI Specification 6.5 Sections 5.2.5.3 (RSDP), 5.2.6 (SDT Header),
//!   5.2.7–5.2.8 (RSDT/XSDT), and 5.2.12 (MADT / `"APIC"`).

use mahi_arch::acpi::{
    AcpiError, MadtInfo, RootSdtIter, RsdpInfo, SdtHeader, RSDP_V2_MIN_LEN, SDT_HEADER_LEN,
    SIG_MADT,
};

use crate::mm;

#[derive(Copy, Clone, Debug)]
pub enum AcpiDiscoveryError {
    MissingRsdp,
    MappingFailed,
    #[allow(dead_code)]
    ParseError(AcpiError),
    MadtNotFound,
}

/// Safely view an identity-mapped physical ACPI table after ensuring its pages are mapped RO+NX.
///
/// # Safety
/// `phys_addr` must point to a firmware-supplied ACPI table within physical address space.
unsafe fn read_phys_bytes(phys_addr: u64, len: usize) -> Result<&'static [u8], AcpiDiscoveryError> {
    if phys_addr == 0 || len == 0 || len > 1024 * 1024 {
        return Err(AcpiDiscoveryError::ParseError(AcpiError::InvalidLength));
    }
    mm::ensure_identity_ro_mapped(phys_addr, len).map_err(|_| AcpiDiscoveryError::MappingFailed)?;
    // SAFETY: `ensure_identity_ro_mapped` verified every page in `[phys_addr, phys_addr + len)`
    // is identity-mapped read-only and firmware ACPI tables are immutable after boot.
    Ok(unsafe { core::slice::from_raw_parts(phys_addr as *const u8, len) })
}

/// Discover and validate ACPI RSDP -> XSDT/RSDT -> MADT (`"APIC"`) from the UEFI RSDP address.
pub fn discover_madt(rsdp_phys: Option<u64>) -> Result<(RsdpInfo, MadtInfo), AcpiDiscoveryError> {
    let rsdp_addr = rsdp_phys.ok_or(AcpiDiscoveryError::MissingRsdp)?;

    // Read up to RSDP v2 length (36 bytes); v1 systems still safely have >= 36 bytes in ACPI reclaim memory.
    // SAFETY: `rsdp_addr` was returned by UEFI `EFI_CONFIGURATION_TABLE`.
    let rsdp_bytes = unsafe { read_phys_bytes(rsdp_addr, RSDP_V2_MIN_LEN)? };
    let rsdp = RsdpInfo::parse(rsdp_bytes).map_err(AcpiDiscoveryError::ParseError)?;

    let (root_addr, _is_xsdt) = rsdp.root_sdt();
    // SAFETY: `root_addr` came from checksum-validated RSDP.
    let root_hdr_bytes = unsafe { read_phys_bytes(root_addr, SDT_HEADER_LEN)? };
    let root_hdr = SdtHeader::parse_prefix(root_hdr_bytes).map_err(AcpiDiscoveryError::ParseError)?;
    // SAFETY: `root_hdr.length` came from a valid SDT header and is bounds-checked (`<= 1 MiB`) in `read_phys_bytes`.
    let root_bytes = unsafe { read_phys_bytes(root_addr, root_hdr.length as usize)? };

    let (_hdr, entries) = RootSdtIter::parse(root_bytes).map_err(AcpiDiscoveryError::ParseError)?;
    for table_phys in entries {
        if table_phys == 0 {
            continue;
        }
        // SAFETY: `table_phys` came from checksum-validated XSDT/RSDT.
        let hdr_bytes = unsafe { read_phys_bytes(table_phys, SDT_HEADER_LEN)? };
        let hdr = match SdtHeader::parse_prefix(hdr_bytes) {
            Ok(h) => h,
            Err(_) => continue,
        };
        if hdr.signature == SIG_MADT {
            // SAFETY: `hdr.length` came from a valid MADT header and is bounds-checked (`<= 1 MiB`) in `read_phys_bytes`.
            let madt_bytes = unsafe { read_phys_bytes(table_phys, hdr.length as usize)? };
            let madt = MadtInfo::parse(madt_bytes).map_err(AcpiDiscoveryError::ParseError)?;
            return Ok((rsdp, madt));
        }
    }

    Err(AcpiDiscoveryError::MadtNotFound)
}
