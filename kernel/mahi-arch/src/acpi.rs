//! Pure `#![forbid(unsafe_code)]` ACPI 6.5 RSDP, XSDT/RSDT, and MADT (`"APIC"`) parser.
//!
//! Primary references:
//! - ACPI Specification Version 6.5:
//!   - Section 5.2.5.3 (Root System Description Pointer `RSDP`, Table 5-3)
//!   - Section 5.2.6 (System Description Table Header `DESCRIPTION_HEADER`, Table 5-4)
//!   - Section 5.2.7 (Root System Description Table `RSDT`)
//!   - Section 5.2.8 (Extended System Description Table `XSDT`)
//!   - Section 5.2.12 (Multiple APIC Description Table `MADT` / `"APIC"`, Tables 5-19..5-27)

pub const RSDP_SIGNATURE: [u8; 8] = *b"RSD PTR ";
pub const RSDP_V1_LEN: usize = 20;
pub const RSDP_V2_MIN_LEN: usize = 36;
pub const SDT_HEADER_LEN: usize = 36;
pub const MADT_HEADER_LEN: usize = 44;

pub const SIG_RSDT: [u8; 4] = *b"RSDT";
pub const SIG_XSDT: [u8; 4] = *b"XSDT";
pub const SIG_MADT: [u8; 4] = *b"APIC";

/// MADT Flags bit 0: `PCAT_COMPAT` (dual-8259 legacy PICs installed and must be masked).
pub const MADT_FLAG_PCAT_COMPAT: u32 = 1 << 0;

/// Maximum entries tracked without dynamic allocation in `MadtInfo`.
pub const MAX_LOCAL_APICS: usize = 32;
pub const MAX_IO_APICS: usize = 8;
pub const MAX_ISOS: usize = 24;
pub const MAX_LAPIC_NMIS: usize = 8;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AcpiError {
    BufferTooShort,
    InvalidSignature,
    InvalidChecksum,
    InvalidLength,
    MalformedEntry,
    UnsupportedRootTable,
}

/// Verify the standard ACPI 8-bit wrapping sum checksum (ACPI 6.5 §5.2.5.3 / §5.2.6).
pub fn verify_acpi_checksum(bytes: &[u8]) -> bool {
    let mut sum: u8 = 0;
    for &b in bytes {
        sum = sum.wrapping_add(b);
    }
    sum == 0
}

/// Validated ACPI Root System Description Pointer (`RSDP`, ACPI 6.5 §5.2.5.3).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RsdpInfo {
    pub revision: u8,
    pub oem_id: [u8; 6],
    pub rsdt_addr: u32,
    pub xsdt_addr: Option<u64>,
}

impl RsdpInfo {
    /// Parse and checksum-verify an RSDP buffer (v1 >= 20 bytes, v2 >= 36 bytes).
    pub fn parse(bytes: &[u8]) -> Result<Self, AcpiError> {
        if bytes.len() < RSDP_V1_LEN {
            return Err(AcpiError::BufferTooShort);
        }
        if bytes[0..8] != RSDP_SIGNATURE {
            return Err(AcpiError::InvalidSignature);
        }
        if !verify_acpi_checksum(&bytes[0..RSDP_V1_LEN]) {
            return Err(AcpiError::InvalidChecksum);
        }

        let mut oem_id = [0u8; 6];
        oem_id.copy_from_slice(&bytes[9..15]);
        let revision = bytes[15];
        let rsdt_addr = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);

        let xsdt_addr = if revision >= 2 {
            if bytes.len() < RSDP_V2_MIN_LEN {
                return Err(AcpiError::BufferTooShort);
            }
            let length = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]) as usize;
            if length < RSDP_V2_MIN_LEN || length > bytes.len() {
                return Err(AcpiError::InvalidLength);
            }
            if !verify_acpi_checksum(&bytes[0..length]) {
                return Err(AcpiError::InvalidChecksum);
            }
            let addr = u64::from_le_bytes([
                bytes[24], bytes[25], bytes[26], bytes[27], bytes[28], bytes[29], bytes[30],
                bytes[31],
            ]);
            if addr != 0 {
                Some(addr)
            } else {
                None
            }
        } else {
            None
        };

        Ok(Self {
            revision,
            oem_id,
            rsdt_addr,
            xsdt_addr,
        })
    }

    /// Physical address of the root SDT (`XSDT` preferred on ACPI 2.0+, else `RSDT`) and whether it is 64-bit XSDT.
    pub const fn root_sdt(&self) -> (u64, bool) {
        if let Some(xsdt) = self.xsdt_addr {
            (xsdt, true)
        } else {
            (self.rsdt_addr as u64, false)
        }
    }
}

/// Validated ACPI `DESCRIPTION_HEADER` (ACPI 6.5 §5.2.6, Table 5-4, 36 bytes).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SdtHeader {
    pub signature: [u8; 4],
    pub length: u32,
    pub revision: u8,
    pub oem_id: [u8; 6],
    pub oem_table_id: [u8; 8],
}

impl SdtHeader {
    /// Parse only the 36-byte header (useful before reading the full `length` bytes from physical memory).
    pub fn parse_prefix(bytes: &[u8]) -> Result<Self, AcpiError> {
        if bytes.len() < SDT_HEADER_LEN {
            return Err(AcpiError::BufferTooShort);
        }
        let mut signature = [0u8; 4];
        signature.copy_from_slice(&bytes[0..4]);
        let length = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if (length as usize) < SDT_HEADER_LEN {
            return Err(AcpiError::InvalidLength);
        }
        let revision = bytes[8];
        let mut oem_id = [0u8; 6];
        oem_id.copy_from_slice(&bytes[10..16]);
        let mut oem_table_id = [0u8; 8];
        oem_table_id.copy_from_slice(&bytes[16..24]);
        Ok(Self {
            signature,
            length,
            revision,
            oem_id,
            oem_table_id,
        })
    }

    /// Parse and verify checksum over the full `length` bytes of an ACPI SDT.
    pub fn parse_and_verify(bytes: &[u8]) -> Result<Self, AcpiError> {
        let hdr = Self::parse_prefix(bytes)?;
        let len = hdr.length as usize;
        if bytes.len() < len {
            return Err(AcpiError::BufferTooShort);
        }
        if !verify_acpi_checksum(&bytes[0..len]) {
            return Err(AcpiError::InvalidChecksum);
        }
        Ok(hdr)
    }
}

/// Iterator over child SDT physical addresses stored in an `XSDT` (64-bit) or `RSDT` (32-bit).
pub struct RootSdtIter<'a> {
    payload: &'a [u8],
    entry_size: usize,
    offset: usize,
}

impl<'a> RootSdtIter<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<(SdtHeader, Self), AcpiError> {
        let hdr = SdtHeader::parse_and_verify(bytes)?;
        let entry_size = match hdr.signature {
            SIG_XSDT => 8,
            SIG_RSDT => 4,
            _ => return Err(AcpiError::UnsupportedRootTable),
        };
        let payload = &bytes[SDT_HEADER_LEN..hdr.length as usize];
        if payload.len() % entry_size != 0 {
            return Err(AcpiError::InvalidLength);
        }
        Ok((
            hdr,
            Self {
                payload,
                entry_size,
                offset: 0,
            },
        ))
    }
}

impl<'a> Iterator for RootSdtIter<'a> {
    type Item = u64;

    fn next(&mut self) -> Option<Self::Item> {
        if self.offset + self.entry_size > self.payload.len() {
            return None;
        }
        let chunk = &self.payload[self.offset..self.offset + self.entry_size];
        self.offset += self.entry_size;
        if self.entry_size == 8 {
            Some(u64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ]))
        } else {
            Some(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as u64)
        }
    }
}

/// MADT Type 0: Processor Local APIC (ACPI 6.5 Table 5-22).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalApicEntry {
    pub acpi_processor_uid: u8,
    pub apic_id: u8,
    pub flags: u32,
}

impl LocalApicEntry {
    /// Bit 0 = Enabled, Bit 1 = Online Capable (ACPI 6.5 Table 5-22).
    pub const fn is_usable(&self) -> bool {
        (self.flags & 0x3) != 0
    }
}

/// MADT Type 1: I/O APIC (ACPI 6.5 Table 5-23).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct IoApicEntry {
    pub id: u8,
    pub mmio_addr: u32,
    pub gsi_base: u32,
}

/// MADT Type 2: Interrupt Source Override (ACPI 6.5 Table 5-24).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct InterruptSourceOverride {
    pub bus: u8,
    pub source_irq: u8,
    pub gsi: u32,
    pub flags: u16,
}

/// MADT Type 4: Local APIC NMI (ACPI 6.5 Table 5-26).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalApicNmi {
    pub acpi_processor_uid: u8,
    pub flags: u16,
    pub lint: u8,
}

/// Parsed Multiple APIC Description Table (`MADT` / `"APIC"`, ACPI 6.5 §5.2.12).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MadtInfo {
    pub lapic_addr: u64,
    pub flags: u32,
    pub local_apics: [LocalApicEntry; MAX_LOCAL_APICS],
    pub local_apic_count: usize,
    pub io_apics: [IoApicEntry; MAX_IO_APICS],
    pub io_apic_count: usize,
    pub isos: [InterruptSourceOverride; MAX_ISOS],
    pub iso_count: usize,
    pub lapic_nmis: [LocalApicNmi; MAX_LAPIC_NMIS],
    pub lapic_nmi_count: usize,
}

impl MadtInfo {
    pub const fn has_legacy_pic(&self) -> bool {
        (self.flags & MADT_FLAG_PCAT_COMPAT) != 0
    }

    pub fn local_apics(&self) -> &[LocalApicEntry] {
        &self.local_apics[..self.local_apic_count]
    }

    pub fn io_apics(&self) -> &[IoApicEntry] {
        &self.io_apics[..self.io_apic_count]
    }

    pub fn isos(&self) -> &[InterruptSourceOverride] {
        &self.isos[..self.iso_count]
    }

    /// Parse and checksum-verify a full MADT (`"APIC"`) table buffer.
    pub fn parse(bytes: &[u8]) -> Result<Self, AcpiError> {
        let hdr = SdtHeader::parse_and_verify(bytes)?;
        if hdr.signature != SIG_MADT {
            return Err(AcpiError::InvalidSignature);
        }
        let total_len = hdr.length as usize;
        if total_len < MADT_HEADER_LEN {
            return Err(AcpiError::InvalidLength);
        }

        let lapic_addr_32 = u32::from_le_bytes([bytes[36], bytes[37], bytes[38], bytes[39]]);
        let flags = u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]);

        let mut info = Self {
            lapic_addr: lapic_addr_32 as u64,
            flags,
            local_apics: [LocalApicEntry::default(); MAX_LOCAL_APICS],
            local_apic_count: 0,
            io_apics: [IoApicEntry::default(); MAX_IO_APICS],
            io_apic_count: 0,
            isos: [InterruptSourceOverride::default(); MAX_ISOS],
            iso_count: 0,
            lapic_nmis: [LocalApicNmi::default(); MAX_LAPIC_NMIS],
            lapic_nmi_count: 0,
        };

        let mut offset = MADT_HEADER_LEN;
        while offset < total_len {
            if offset + 2 > total_len {
                return Err(AcpiError::MalformedEntry);
            }
            let entry_type = bytes[offset];
            let entry_len = bytes[offset + 1] as usize;
            if entry_len < 2 || offset + entry_len > total_len {
                return Err(AcpiError::MalformedEntry);
            }
            let e = &bytes[offset..offset + entry_len];

            match entry_type {
                // Type 0: Processor Local APIC (Table 5-22, length 8)
                0 => {
                    if entry_len < 8 {
                        return Err(AcpiError::MalformedEntry);
                    }
                    if info.local_apic_count < MAX_LOCAL_APICS {
                        info.local_apics[info.local_apic_count] = LocalApicEntry {
                            acpi_processor_uid: e[2],
                            apic_id: e[3],
                            flags: u32::from_le_bytes([e[4], e[5], e[6], e[7]]),
                        };
                        info.local_apic_count += 1;
                    }
                }
                // Type 1: I/O APIC (Table 5-23, length 12)
                1 => {
                    if entry_len < 12 {
                        return Err(AcpiError::MalformedEntry);
                    }
                    if info.io_apic_count < MAX_IO_APICS {
                        info.io_apics[info.io_apic_count] = IoApicEntry {
                            id: e[2],
                            mmio_addr: u32::from_le_bytes([e[4], e[5], e[6], e[7]]),
                            gsi_base: u32::from_le_bytes([e[8], e[9], e[10], e[11]]),
                        };
                        info.io_apic_count += 1;
                    }
                }
                // Type 2: Interrupt Source Override (Table 5-24, length 10)
                2 => {
                    if entry_len < 10 {
                        return Err(AcpiError::MalformedEntry);
                    }
                    if info.iso_count < MAX_ISOS {
                        info.isos[info.iso_count] = InterruptSourceOverride {
                            bus: e[2],
                            source_irq: e[3],
                            gsi: u32::from_le_bytes([e[4], e[5], e[6], e[7]]),
                            flags: u16::from_le_bytes([e[8], e[9]]),
                        };
                        info.iso_count += 1;
                    }
                }
                // Type 4: Local APIC NMI (Table 5-26, length 6)
                4 => {
                    if entry_len < 6 {
                        return Err(AcpiError::MalformedEntry);
                    }
                    if info.lapic_nmi_count < MAX_LAPIC_NMIS {
                        info.lapic_nmis[info.lapic_nmi_count] = LocalApicNmi {
                            acpi_processor_uid: e[2],
                            flags: u16::from_le_bytes([e[3], e[4]]),
                            lint: e[5],
                        };
                        info.lapic_nmi_count += 1;
                    }
                }
                // Type 5: Local APIC Address Override (Table 5-27, length 12)
                5 => {
                    if entry_len < 12 {
                        return Err(AcpiError::MalformedEntry);
                    }
                    info.lapic_addr = u64::from_le_bytes([
                        e[4], e[5], e[6], e[7], e[8], e[9], e[10], e[11],
                    ]);
                }
                // Unknown or future ACPI 6.5 structures (x2APIC, GIC, etc.) are skipped cleanly.
                _ => {}
            }

            offset += entry_len;
        }

        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_checksum(buf: &mut [u8], csum_idx: usize) {
        buf[csum_idx] = 0;
        let sum = buf.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        buf[csum_idx] = 0u8.wrapping_sub(sum);
    }

    #[test]
    fn parses_rsdp_v2_and_rejects_bad_checksum() {
        let mut rsdp = [0u8; 36];
        rsdp[0..8].copy_from_slice(&RSDP_SIGNATURE);
        rsdp[9..15].copy_from_slice(b"BOCHS ");
        rsdp[15] = 2; // ACPI 2.0+
        rsdp[16..20].copy_from_slice(&0x07FE_0000u32.to_le_bytes());
        rsdp[20..24].copy_from_slice(&36u32.to_le_bytes());
        rsdp[24..32].copy_from_slice(&0x0000_0000_07FE_1000u64.to_le_bytes());
        set_checksum(&mut rsdp[0..20], 8);
        set_checksum(&mut rsdp[0..36], 32);

        let info = RsdpInfo::parse(&rsdp).expect("valid RSDP v2");
        assert_eq!(info.revision, 2);
        assert_eq!(info.root_sdt(), (0x07FE_1000, true));

        // Corrupt extended checksum
        rsdp[30] ^= 0x01;
        assert_eq!(RsdpInfo::parse(&rsdp), Err(AcpiError::InvalidChecksum));
    }

    #[test]
    fn parses_xsdt_and_madt_entries_including_lapic_override() {
        // Build XSDT with two 64-bit table addresses
        let mut xsdt = vec![0u8; SDT_HEADER_LEN + 16];
        xsdt[0..4].copy_from_slice(&SIG_XSDT);
        let xsdt_len = xsdt.len() as u32;
        xsdt[4..8].copy_from_slice(&xsdt_len.to_le_bytes());
        xsdt[8] = 1;
        xsdt[36..44].copy_from_slice(&0x07FE_2000u64.to_le_bytes());
        xsdt[44..52].copy_from_slice(&0x07FE_3000u64.to_le_bytes());
        set_checksum(&mut xsdt, 9);

        let (hdr, iter) = RootSdtIter::parse(&xsdt).expect("valid XSDT");
        assert_eq!(hdr.signature, SIG_XSDT);
        let addrs: Vec<u64> = iter.collect();
        assert_eq!(addrs, vec![0x07FE_2000, 0x07FE_3000]);

        // Build MADT with Type 0 (LAPIC), Type 1 (IOAPIC), Type 2 (ISO IRQ0->GSI2), Type 5 (64-bit LAPIC override)
        let mut madt = vec![0u8; MADT_HEADER_LEN];
        madt[0..4].copy_from_slice(&SIG_MADT);
        madt[8] = 3;
        madt[36..40].copy_from_slice(&0xFEE0_0000u32.to_le_bytes());
        madt[40..44].copy_from_slice(&MADT_FLAG_PCAT_COMPAT.to_le_bytes());

        // Type 0: Processor Local APIC (UID=0, APIC ID=0, Enabled=1)
        madt.extend_from_slice(&[0, 8, 0, 0, 1, 0, 0, 0]);
        // Type 1: I/O APIC (ID=0, addr=0xFEC00000, gsi_base=0)
        let mut ioapic = [0u8; 12];
        ioapic[0] = 1;
        ioapic[1] = 12;
        ioapic[2] = 0;
        ioapic[4..8].copy_from_slice(&0xFEC0_0000u32.to_le_bytes());
        madt.extend_from_slice(&ioapic);
        // Type 2: ISO (bus=0, src=0, gsi=2, flags=0)
        let mut iso = [0u8; 10];
        iso[0] = 2;
        iso[1] = 10;
        iso[3] = 0;
        iso[4..8].copy_from_slice(&2u32.to_le_bytes());
        madt.extend_from_slice(&iso);
        // Type 5: 64-bit Local APIC address override
        let mut ovr = [0u8; 12];
        ovr[0] = 5;
        ovr[1] = 12;
        ovr[4..12].copy_from_slice(&0x0000_0000_FEE0_0000u64.to_le_bytes());
        madt.extend_from_slice(&ovr);

        let total_len = madt.len() as u32;
        madt[4..8].copy_from_slice(&total_len.to_le_bytes());
        set_checksum(&mut madt, 9);

        let parsed = MadtInfo::parse(&madt).expect("valid MADT");
        assert!(parsed.has_legacy_pic());
        assert_eq!(parsed.lapic_addr, 0xFEE0_0000);
        assert_eq!(parsed.local_apics().len(), 1);
        assert!(parsed.local_apics()[0].is_usable());
        assert_eq!(parsed.io_apics().len(), 1);
        assert_eq!(parsed.io_apics()[0].mmio_addr, 0xFEC0_0000);
        assert_eq!(parsed.isos().len(), 1);
        assert_eq!(parsed.isos()[0].gsi, 2);
    }
}
