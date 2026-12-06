//! Minimal `#![forbid(unsafe_code)]` PE32+ (UEFI x64) section header parser for W^X kernel mapping.
//!
//! Primary reference:
//! - Microsoft PE Format Specification (PE/COFF):
//!   - MS-DOS Stub `e_lfanew` at offset `0x3C`
//!   - PE Signature `"PE\0\0"` (4 bytes) + COFF File Header (20 bytes)
//!   - Optional Header PE32+ magic `0x020B`
//!   - Section Table (`IMAGE_SECTION_HEADER`, 40 bytes per section):
//!     - `VirtualSize` (+8), `VirtualAddress` (+12), `Characteristics` (+36)
//!     - `IMAGE_SCN_MEM_EXECUTE` (`0x2000_0000`), `IMAGE_SCN_MEM_READ` (`0x4000_0000`),
//!       `IMAGE_SCN_MEM_WRITE` (`0x8000_0000`).

use crate::paging::{PagePermissions, PagingError};

pub const PE32_PLUS_MAGIC: u16 = 0x020B;
pub const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;
pub const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
pub const IMAGE_SCN_MEM_WRITE: u32 = 0x8000_0000;

/// Maximum number of PE sections captured without heap allocation.
pub const MAX_PE_SECTIONS: usize = 16;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PeError {
    BufferTooSmall,
    BadDosMagic,
    BadPeSignature,
    NotPe32Plus(u16),
    TooManySections(usize),
    WxSectionViolation,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PeSection {
    pub name: [u8; 8],
    pub virtual_address: u32,
    pub virtual_size: u32,
    pub characteristics: u32,
    pub permissions: PagePermissions,
}

impl PeSection {
    pub fn name_str(&self) -> &str {
        let len = self.name.iter().position(|&b| b == 0).unwrap_or(8);
        core::str::from_utf8(&self.name[..len]).unwrap_or("?")
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ParsedPeImage {
    pub section_alignment: u32,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub section_count: usize,
    pub sections: [Option<PeSection>; MAX_PE_SECTIONS],
}

impl ParsedPeImage {
    pub fn sections(&self) -> impl Iterator<Item = &PeSection> {
        self.sections[..self.section_count]
            .iter()
            .filter_map(|s| s.as_ref())
    }
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let b = buf.get(off..off + 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let b = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Map PE section characteristics to strict W^X `PagePermissions`.
pub const fn section_characteristics_to_perms(
    characteristics: u32,
) -> Result<PagePermissions, PagingError> {
    let w = (characteristics & IMAGE_SCN_MEM_WRITE) != 0;
    let x = (characteristics & IMAGE_SCN_MEM_EXECUTE) != 0;
    if w && x {
        return Err(PagingError::WxViolation);
    }
    if x {
        Ok(PagePermissions::KernelCode)
    } else if w {
        Ok(PagePermissions::KernelData)
    } else {
        Ok(PagePermissions::KernelRoData)
    }
}

/// Parse PE32+ headers and section table from the beginning of a loaded UEFI image.
pub fn parse_pe32_plus_headers(image_bytes: &[u8]) -> Result<ParsedPeImage, PeError> {
    if image_bytes.len() < 0x40 {
        return Err(PeError::BufferTooSmall);
    }
    if &image_bytes[0..2] != b"MZ" {
        return Err(PeError::BadDosMagic);
    }
    let pe_off = read_u32_le(image_bytes, 0x3C).ok_or(PeError::BufferTooSmall)? as usize;
    let sig = image_bytes
        .get(pe_off..pe_off + 4)
        .ok_or(PeError::BufferTooSmall)?;
    if sig != b"PE\0\0" {
        return Err(PeError::BadPeSignature);
    }

    // COFF File Header starts at pe_off + 4 (20 bytes total)
    let coff_off = pe_off + 4;
    let num_sections = read_u16_le(image_bytes, coff_off + 2).ok_or(PeError::BufferTooSmall)? as usize;
    let opt_hdr_size = read_u16_le(image_bytes, coff_off + 16).ok_or(PeError::BufferTooSmall)? as usize;
    if num_sections > MAX_PE_SECTIONS {
        return Err(PeError::TooManySections(num_sections));
    }

    // Optional Header starts immediately after the 20-byte COFF header
    let opt_off = coff_off + 20;
    if opt_hdr_size < 64 {
        return Err(PeError::BufferTooSmall);
    }
    let magic = read_u16_le(image_bytes, opt_off).ok_or(PeError::BufferTooSmall)?;
    if magic != PE32_PLUS_MAGIC {
        return Err(PeError::NotPe32Plus(magic));
    }

    let section_alignment = read_u32_le(image_bytes, opt_off + 32).ok_or(PeError::BufferTooSmall)?;
    let size_of_image = read_u32_le(image_bytes, opt_off + 56).ok_or(PeError::BufferTooSmall)?;
    let size_of_headers = read_u32_le(image_bytes, opt_off + 60).ok_or(PeError::BufferTooSmall)?;

    let sec_table_off = opt_off + opt_hdr_size;
    let mut sections = [None; MAX_PE_SECTIONS];
    for i in 0..num_sections {
        let off = sec_table_off + i * 40;
        let hdr = image_bytes
            .get(off..off + 40)
            .ok_or(PeError::BufferTooSmall)?;
        let mut name = [0u8; 8];
        name.copy_from_slice(&hdr[0..8]);
        let virtual_size = read_u32_le(hdr, 8).ok_or(PeError::BufferTooSmall)?;
        let virtual_address = read_u32_le(hdr, 12).ok_or(PeError::BufferTooSmall)?;
        let characteristics = read_u32_le(hdr, 36).ok_or(PeError::BufferTooSmall)?;
        let permissions = section_characteristics_to_perms(characteristics)
            .map_err(|_| PeError::WxSectionViolation)?;

        sections[i] = Some(PeSection {
            name,
            virtual_address,
            virtual_size,
            characteristics,
            permissions,
        });
    }

    Ok(ParsedPeImage {
        section_alignment,
        size_of_image,
        size_of_headers,
        section_count: num_sections,
        sections,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_synthetic_pe(sections: &[(&[u8; 8], u32, u32, u32)]) -> Vec<u8> {
        let mut buf = vec![0u8; 0x400];
        buf[0..2].copy_from_slice(b"MZ");
        let pe_off = 0x80usize;
        buf[0x3C..0x40].copy_from_slice(&(pe_off as u32).to_le_bytes());
        buf[pe_off..pe_off + 4].copy_from_slice(b"PE\0\0");
        // COFF: num_sections, opt_hdr_size=0x70
        let coff = pe_off + 4;
        buf[coff + 2..coff + 4].copy_from_slice(&(sections.len() as u16).to_le_bytes());
        buf[coff + 16..coff + 18].copy_from_slice(&(0x70u16).to_le_bytes());
        // Optional header PE32+
        let opt = coff + 20;
        buf[opt..opt + 2].copy_from_slice(&PE32_PLUS_MAGIC.to_le_bytes());
        buf[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes()); // SectionAlignment
        buf[opt + 56..opt + 60].copy_from_slice(&0x5000u32.to_le_bytes()); // SizeOfImage
        buf[opt + 60..opt + 64].copy_from_slice(&0x0400u32.to_le_bytes()); // SizeOfHeaders

        let sec_base = opt + 0x70;
        for (i, &(name, vaddr, vsize, chars)) in sections.iter().enumerate() {
            let off = sec_base + i * 40;
            buf[off..off + 8].copy_from_slice(name);
            buf[off + 8..off + 12].copy_from_slice(&vsize.to_le_bytes());
            buf[off + 12..off + 16].copy_from_slice(&vaddr.to_le_bytes());
            buf[off + 36..off + 40].copy_from_slice(&chars.to_le_bytes());
        }
        buf
    }

    #[test]
    fn parses_wx_pe32_plus_sections() {
        let pe = build_synthetic_pe(&[
            (b".text\0\0\0", 0x1000, 0x1800, IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_EXECUTE),
            (b".rdata\0\0", 0x3000, 0x0500, IMAGE_SCN_MEM_READ),
            (b".data\0\0\0", 0x4000, 0x0900, IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE),
        ]);
        let parsed = parse_pe32_plus_headers(&pe).expect("valid PE32+");
        assert_eq!(parsed.section_alignment, 0x1000);
        assert_eq!(parsed.section_count, 3);
        let secs: Vec<_> = parsed.sections().collect();
        assert_eq!(secs[0].name_str(), ".text");
        assert_eq!(secs[0].permissions, PagePermissions::KernelCode);
        assert_eq!(secs[1].name_str(), ".rdata");
        assert_eq!(secs[1].permissions, PagePermissions::KernelRoData);
        assert_eq!(secs[2].name_str(), ".data");
        assert_eq!(secs[2].permissions, PagePermissions::KernelData);
    }

    #[test]
    fn rejects_rwx_section_as_wx_violation() {
        let pe = build_synthetic_pe(&[(
            b".bad\0\0\0\0",
            0x1000,
            0x1000,
            IMAGE_SCN_MEM_READ | IMAGE_SCN_MEM_WRITE | IMAGE_SCN_MEM_EXECUTE,
        )]);
        assert_eq!(parse_pe32_plus_headers(&pe), Err(PeError::WxSectionViolation));
    }
}
