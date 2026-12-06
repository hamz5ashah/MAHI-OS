//! Pure `#![forbid(unsafe_code)]` minimal static ELF64 (`ET_EXEC`, `EM_X86_64`) parser and validator.
//!
//! Primary references:
//! - ELF-64 Object File Format, Version 1.5 Draft 2 (Section 2: File Header `Elf64_Ehdr`,
//!   Section 6: Program Header `Elf64_Phdr`)
//! - System V Application Binary Interface, AMD64 Architecture Processor Supplement
//!   (`EM_X86_64 = 62`, `PT_LOAD = 1`, `PF_X = 1`, `PF_W = 2`, `PF_R = 4`).
//!
//! Security invariants enforced at parse time:
//! 1. Only static 64-bit little-endian `ET_EXEC` x86_64 binaries are accepted.
//! 2. Strict W^X: any `PT_LOAD` segment with both `PF_W` and `PF_X` is rejected (`WxSegmentViolation`).
//! 3. Every `PT_LOAD` page range must lie strictly inside `[USER_SPACE_MIN, USER_SPACE_MAX)`.
//! 4. Page-aligned `PT_LOAD` ranges must not overlap (`OverlappingSegments`).
//! 5. `e_entry` must lie inside an executable (`PF_X`) `PT_LOAD` segment.

use crate::frame::PAGE_SIZE;
use crate::paging::PagePermissions;
use crate::syscall::{USER_SPACE_MAX, USER_SPACE_MIN};

pub const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
pub const ELFCLASS64: u8 = 2;
pub const ELFDATA2LSB: u8 = 1;
pub const EV_CURRENT: u8 = 1;
pub const ET_EXEC: u16 = 2;
pub const EM_X86_64: u16 = 62;

pub const PT_LOAD: u32 = 1;
pub const PF_X: u32 = 1 << 0;
pub const PF_W: u32 = 1 << 1;
pub const PF_R: u32 = 1 << 2;

pub const ELF64_EHDR_SIZE: usize = 64;
pub const ELF64_PHDR_SIZE: usize = 56;
pub const MAX_LOAD_SEGMENTS: usize = 8;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ElfError {
    Truncated,
    InvalidMagic,
    UnsupportedClassOrEndian,
    UnsupportedType(u16),
    UnsupportedMachine(u16),
    InvalidProgramHeaders,
    TooManyLoadSegments,
    NoLoadSegments,
    InvalidSegmentSizes,
    SegmentFileOutOfBounds,
    WxSegmentViolation,
    SegmentOutOfUserRange,
    OverlappingSegments,
    EntryOutsideExecutableSegment,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ElfLoadSegment {
    pub file_offset: usize,
    pub file_size: usize,
    pub vaddr: u64,
    pub mem_size: usize,
    pub page_start: u64,
    pub page_end: u64,
    pub permissions: PagePermissions,
    pub executable: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Elf64Image {
    pub entry_point: u64,
    pub segment_count: usize,
    segments: [ElfLoadSegment; MAX_LOAD_SEGMENTS],
}

impl Elf64Image {
    pub fn segments(&self) -> &[ElfLoadSegment] {
        &self.segments[..self.segment_count]
    }
}

const EMPTY_SEGMENT: ElfLoadSegment = ElfLoadSegment {
    file_offset: 0,
    file_size: 0,
    vaddr: 0,
    mem_size: 0,
    page_start: 0,
    page_end: 0,
    permissions: PagePermissions::UserRoData,
    executable: false,
};

#[inline]
fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let b: [u8; 2] = buf.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(b))
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let b: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(b))
}

#[inline]
fn read_u64_le(buf: &[u8], off: usize) -> Option<u64> {
    let b: [u8; 8] = buf.get(off..off + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(b))
}

/// Parse and validate a static x86_64 `ET_EXEC` ELF64 image from a raw byte slice.
pub fn parse_elf64_exec(bytes: &[u8]) -> Result<Elf64Image, ElfError> {
    if bytes.len() < ELF64_EHDR_SIZE {
        return Err(ElfError::Truncated);
    }
    if bytes[0..4] != ELF_MAGIC {
        return Err(ElfError::InvalidMagic);
    }
    if bytes[4] != ELFCLASS64 || bytes[5] != ELFDATA2LSB || bytes[6] != EV_CURRENT {
        return Err(ElfError::UnsupportedClassOrEndian);
    }

    let e_type = read_u16_le(bytes, 16).ok_or(ElfError::Truncated)?;
    if e_type != ET_EXEC {
        return Err(ElfError::UnsupportedType(e_type));
    }
    let e_machine = read_u16_le(bytes, 18).ok_or(ElfError::Truncated)?;
    if e_machine != EM_X86_64 {
        return Err(ElfError::UnsupportedMachine(e_machine));
    }
    let e_version = read_u32_le(bytes, 20).ok_or(ElfError::Truncated)?;
    if e_version != EV_CURRENT as u32 {
        return Err(ElfError::UnsupportedClassOrEndian);
    }

    let e_entry = read_u64_le(bytes, 24).ok_or(ElfError::Truncated)?;
    let e_phoff = read_u64_le(bytes, 32).ok_or(ElfError::Truncated)?;
    let e_phentsize = read_u16_le(bytes, 54).ok_or(ElfError::Truncated)? as usize;
    let e_phnum = read_u16_le(bytes, 56).ok_or(ElfError::Truncated)? as usize;

    if e_phentsize != ELF64_PHDR_SIZE || e_phnum == 0 {
        return Err(ElfError::InvalidProgramHeaders);
    }
    let ph_total = e_phnum
        .checked_mul(e_phentsize)
        .ok_or(ElfError::InvalidProgramHeaders)?;
    let ph_start = usize::try_from(e_phoff).map_err(|_| ElfError::InvalidProgramHeaders)?;
    let ph_end = ph_start
        .checked_add(ph_total)
        .ok_or(ElfError::InvalidProgramHeaders)?;
    if ph_end > bytes.len() {
        return Err(ElfError::InvalidProgramHeaders);
    }

    let mut segments = [EMPTY_SEGMENT; MAX_LOAD_SEGMENTS];
    let mut segment_count = 0usize;
    let mut entry_valid = false;

    for i in 0..e_phnum {
        let off = ph_start + i * e_phentsize;
        let p_type = read_u32_le(bytes, off).ok_or(ElfError::Truncated)?;
        if p_type != PT_LOAD {
            continue;
        }
        if segment_count >= MAX_LOAD_SEGMENTS {
            return Err(ElfError::TooManyLoadSegments);
        }

        let p_flags = read_u32_le(bytes, off + 4).ok_or(ElfError::Truncated)?;
        let p_offset = read_u64_le(bytes, off + 8).ok_or(ElfError::Truncated)?;
        let p_vaddr = read_u64_le(bytes, off + 16).ok_or(ElfError::Truncated)?;
        let p_filesz = read_u64_le(bytes, off + 32).ok_or(ElfError::Truncated)?;
        let p_memsz = read_u64_le(bytes, off + 40).ok_or(ElfError::Truncated)?;

        if p_memsz == 0 || p_filesz > p_memsz {
            return Err(ElfError::InvalidSegmentSizes);
        }

        let file_offset = usize::try_from(p_offset).map_err(|_| ElfError::SegmentFileOutOfBounds)?;
        let file_size = usize::try_from(p_filesz).map_err(|_| ElfError::SegmentFileOutOfBounds)?;
        let mem_size = usize::try_from(p_memsz).map_err(|_| ElfError::InvalidSegmentSizes)?;
        let file_end = file_offset
            .checked_add(file_size)
            .ok_or(ElfError::SegmentFileOutOfBounds)?;
        if file_end > bytes.len() {
            return Err(ElfError::SegmentFileOutOfBounds);
        }

        let writable = (p_flags & PF_W) != 0;
        let executable = (p_flags & PF_X) != 0;
        if writable && executable {
            return Err(ElfError::WxSegmentViolation);
        }

        let vaddr_end = p_vaddr
            .checked_add(p_memsz)
            .ok_or(ElfError::SegmentOutOfUserRange)?;
        let page_start = p_vaddr & !(PAGE_SIZE - 1);
        let page_end = vaddr_end
            .checked_add(PAGE_SIZE - 1)
            .ok_or(ElfError::SegmentOutOfUserRange)?
            & !(PAGE_SIZE - 1);

        if page_start < USER_SPACE_MIN || page_end > USER_SPACE_MAX || page_end <= page_start {
            return Err(ElfError::SegmentOutOfUserRange);
        }

        // Reject page-level overlap with any previously parsed PT_LOAD segment.
        for prev in &segments[..segment_count] {
            if page_start < prev.page_end && prev.page_start < page_end {
                return Err(ElfError::OverlappingSegments);
            }
        }

        let permissions = if executable {
            PagePermissions::UserCode
        } else if writable {
            PagePermissions::UserData
        } else {
            PagePermissions::UserRoData
        };

        if executable && e_entry >= p_vaddr && e_entry < vaddr_end {
            entry_valid = true;
        }

        segments[segment_count] = ElfLoadSegment {
            file_offset,
            file_size,
            vaddr: p_vaddr,
            mem_size,
            page_start,
            page_end,
            permissions,
            executable,
        };
        segment_count += 1;
    }

    if segment_count == 0 {
        return Err(ElfError::NoLoadSegments);
    }
    if !entry_valid {
        return Err(ElfError::EntryOutsideExecutableSegment);
    }

    Ok(Elf64Image {
        entry_point: e_entry,
        segment_count,
        segments,
    })
}

/// Build a valid minimal static x86_64 ELF64 binary into a caller-provided byte buffer
/// (used by host unit tests and Stage 4 in-kernel Ring 3 verification payloads).
///
/// Places `code` in a `PF_R | PF_X` segment at `code_vaddr` and optional `rodata` in a separate
/// `PF_R` (RO+NX) page-aligned segment at `rodata_vaddr`. Returns total ELF byte length.
pub fn encode_static_elf64(
    out: &mut [u8],
    code_vaddr: u64,
    code: &[u8],
    rodata_vaddr: u64,
    rodata: &[u8],
) -> Option<usize> {
    let has_rodata = !rodata.is_empty();
    let phnum: usize = if has_rodata { 2 } else { 1 };
    let phoff: usize = ELF64_EHDR_SIZE;
    let code_off: usize = phoff + phnum * ELF64_PHDR_SIZE;
    let rodata_off: usize = code_off + code.len();
    let total_len: usize = rodata_off + rodata.len();

    if total_len > out.len() || code.is_empty() {
        return None;
    }
    for b in &mut out[..total_len] {
        *b = 0;
    }

    // ELF64 Header (64 bytes)
    out[0..4].copy_from_slice(&ELF_MAGIC);
    out[4] = ELFCLASS64;
    out[5] = ELFDATA2LSB;
    out[6] = EV_CURRENT;
    out[16..18].copy_from_slice(&ET_EXEC.to_le_bytes());
    out[18..20].copy_from_slice(&EM_X86_64.to_le_bytes());
    out[20..24].copy_from_slice(&(EV_CURRENT as u32).to_le_bytes());
    out[24..32].copy_from_slice(&code_vaddr.to_le_bytes()); // e_entry
    out[32..40].copy_from_slice(&(phoff as u64).to_le_bytes()); // e_phoff
    out[52..54].copy_from_slice(&(ELF64_EHDR_SIZE as u16).to_le_bytes());
    out[54..56].copy_from_slice(&(ELF64_PHDR_SIZE as u16).to_le_bytes());
    out[56..58].copy_from_slice(&(phnum as u16).to_le_bytes());

    // Program Header 0: .text (PT_LOAD, PF_R | PF_X)
    write_phdr(
        &mut out[phoff..phoff + ELF64_PHDR_SIZE],
        PT_LOAD,
        PF_R | PF_X,
        code_off as u64,
        code_vaddr,
        code.len() as u64,
        code.len() as u64,
    );

    if has_rodata {
        let ph1 = phoff + ELF64_PHDR_SIZE;
        write_phdr(
            &mut out[ph1..ph1 + ELF64_PHDR_SIZE],
            PT_LOAD,
            PF_R,
            rodata_off as u64,
            rodata_vaddr,
            rodata.len() as u64,
            rodata.len() as u64,
        );
    }

    out[code_off..code_off + code.len()].copy_from_slice(code);
    if has_rodata {
        out[rodata_off..rodata_off + rodata.len()].copy_from_slice(rodata);
    }
    Some(total_len)
}

fn write_phdr(
    dst: &mut [u8],
    p_type: u32,
    p_flags: u32,
    p_offset: u64,
    p_vaddr: u64,
    p_filesz: u64,
    p_memsz: u64,
) {
    dst[0..4].copy_from_slice(&p_type.to_le_bytes());
    dst[4..8].copy_from_slice(&p_flags.to_le_bytes());
    dst[8..16].copy_from_slice(&p_offset.to_le_bytes());
    dst[16..24].copy_from_slice(&p_vaddr.to_le_bytes());
    dst[24..32].copy_from_slice(&p_vaddr.to_le_bytes());
    dst[32..40].copy_from_slice(&p_filesz.to_le_bytes());
    dst[40..48].copy_from_slice(&p_memsz.to_le_bytes());
    dst[48..56].copy_from_slice(&PAGE_SIZE.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syscall::USER_DEFAULT_CODE_BASE;

    #[test]
    fn parses_valid_two_segment_wx_elf64_image() {
        let mut buf = [0u8; 512];
        let code = [0x90u8, 0x0F, 0x05]; // nop; syscall
        let rodata = b"hello from ring3\n";
        let code_va = USER_DEFAULT_CODE_BASE;
        let rodata_va = USER_DEFAULT_CODE_BASE + PAGE_SIZE;

        let len = encode_static_elf64(&mut buf, code_va, &code, rodata_va, rodata)
            .expect("encode succeeds");
        let img = parse_elf64_exec(&buf[..len]).expect("valid ELF64");

        assert_eq!(img.entry_point, code_va);
        assert_eq!(img.segments().len(), 2);
        assert_eq!(img.segments()[0].permissions, PagePermissions::UserCode);
        assert_eq!(img.segments()[0].page_start, code_va);
        assert_eq!(img.segments()[1].permissions, PagePermissions::UserRoData);
        assert_eq!(img.segments()[1].page_start, rodata_va);
    }

    #[test]
    fn rejects_rwx_overlapping_and_out_of_range_segments() {
        let mut buf = [0u8; 512];
        let code = [0x90u8; 8];
        let rodata = [0x41u8; 8];
        let code_va = USER_DEFAULT_CODE_BASE;
        let rodata_va = USER_DEFAULT_CODE_BASE + PAGE_SIZE;
        let len = encode_static_elf64(&mut buf, code_va, &code, rodata_va, &rodata).unwrap();

        // 1. Mutate PHDR[0] flags to PF_R | PF_W | PF_X -> must reject W^X violation.
        let mut rwx = buf;
        rwx[ELF64_EHDR_SIZE + 4..ELF64_EHDR_SIZE + 8]
            .copy_from_slice(&(PF_R | PF_W | PF_X).to_le_bytes());
        assert_eq!(
            parse_elf64_exec(&rwx[..len]),
            Err(ElfError::WxSegmentViolation)
        );

        // 2. Overlapping segments on same 4 KiB page -> must reject.
        let mut overlap = [0u8; 512];
        let olen =
            encode_static_elf64(&mut overlap, code_va, &code, code_va + 0x100, &rodata).unwrap();
        assert_eq!(
            parse_elf64_exec(&overlap[..olen]),
            Err(ElfError::OverlappingSegments)
        );

        // 3. Out-of-range kernel address (PML4[0] or higher-half) -> must reject.
        let mut kernel_seg = [0u8; 512];
        let klen = encode_static_elf64(
            &mut kernel_seg,
            0xFFFF_8000_0040_0000,
            &code,
            0,
            &[],
        )
        .unwrap();
        assert_eq!(
            parse_elf64_exec(&kernel_seg[..klen]),
            Err(ElfError::SegmentOutOfUserRange)
        );

        let mut low_seg = [0u8; 512];
        let llen = encode_static_elf64(&mut low_seg, 0x0000_0000_0040_0000, &code, 0, &[]).unwrap();
        assert_eq!(
            parse_elf64_exec(&low_seg[..llen]),
            Err(ElfError::SegmentOutOfUserRange)
        );

        // 4. Non-ET_EXEC (e.g. ET_DYN = 3) -> must reject.
        let mut dyn_elf = buf;
        dyn_elf[16..18].copy_from_slice(&3u16.to_le_bytes());
        assert_eq!(
            parse_elf64_exec(&dyn_elf[..len]),
            Err(ElfError::UnsupportedType(3))
        );

        // 5. Entry point outside executable segment -> must reject.
        let mut bad_entry = buf;
        bad_entry[24..32].copy_from_slice(&rodata_va.to_le_bytes());
        assert_eq!(
            parse_elf64_exec(&bad_entry[..len]),
            Err(ElfError::EntryOutsideExecutableSegment)
        );
    }
}
