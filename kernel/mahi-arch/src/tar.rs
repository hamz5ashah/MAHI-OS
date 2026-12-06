//! Pure `#![forbid(unsafe_code)]` POSIX.1-1988 `ustar` read-only tar archive parser.
//!
//! Used by Stage 5 to locate and extract static ELF64 user binaries from the read-only
//! VirtIO-blk rootfs image without any unsafe code or external dependencies.
//!
//! Primary reference:
//! - IEEE Std 1003.1-1988 (POSIX.1-1988) `ustar` Interchange Format (512-byte header block).

/// Standard `ustar` block size in bytes.
pub const TAR_BLOCK_SIZE: usize = 512;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TarError {
    TruncatedArchive,
    InvalidMagic,
    ChecksumMismatch,
    InvalidOctalField,
    PathTooLong,
    FileNotFound,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TarHeader {
    pub path_buf: [u8; 256],
    pub path_len: usize,
    pub size: usize,
    pub typeflag: u8,
}

impl TarHeader {
    pub fn path_str(&self) -> &str {
        core::str::from_utf8(&self.path_buf[..self.path_len]).unwrap_or("")
    }

    #[inline]
    pub const fn is_regular_file(&self) -> bool {
        self.typeflag == b'0' || self.typeflag == 0
    }
}

fn is_zero_block(block: &[u8; TAR_BLOCK_SIZE]) -> bool {
    block.iter().all(|&b| b == 0)
}

fn parse_octal(field: &[u8]) -> Result<usize, TarError> {
    let mut val = 0usize;
    let mut saw_digit = false;
    for &b in field {
        if b == 0 || b == b' ' {
            if saw_digit {
                break;
            }
            continue;
        }
        if !(b'0'..=b'7').contains(&b) {
            return Err(TarError::InvalidOctalField);
        }
        saw_digit = true;
        val = val
            .checked_mul(8)
            .and_then(|v| v.checked_add((b - b'0') as usize))
            .ok_or(TarError::InvalidOctalField)?;
    }
    if !saw_digit {
        return Ok(0);
    }
    Ok(val)
}

fn cstr_slice(field: &[u8]) -> &[u8] {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    &field[..end]
}

fn compute_ustar_checksum(block: &[u8; TAR_BLOCK_SIZE]) -> usize {
    let mut sum = 0usize;
    for (i, &b) in block.iter().enumerate() {
        if (148..156).contains(&i) {
            sum += b' ' as usize;
        } else {
            sum += b as usize;
        }
    }
    sum
}

/// Parse a single 512-byte POSIX `ustar` header block.
/// Returns `Ok(None)` on an all-zero end-of-archive block.
pub fn parse_ustar_header(block: &[u8; TAR_BLOCK_SIZE]) -> Result<Option<TarHeader>, TarError> {
    if is_zero_block(block) {
        return Ok(None);
    }

    // POSIX ustar magic is "ustar\0" at offset 257..263 (GNU tar uses "ustar ").
    let magic = &block[257..263];
    if magic != b"ustar\0" && magic != b"ustar " {
        return Err(TarError::InvalidMagic);
    }

    let expected_sum = parse_octal(&block[148..156])?;
    let actual_sum = compute_ustar_checksum(block);
    if expected_sum != actual_sum {
        return Err(TarError::ChecksumMismatch);
    }

    let size = parse_octal(&block[124..136])?;
    let typeflag = block[156];
    let name = cstr_slice(&block[0..100]);
    let prefix = cstr_slice(&block[345..500]);

    let mut path_buf = [0u8; 256];
    let mut path_len = 0usize;
    if !prefix.is_empty() {
        if prefix.len() + 1 + name.len() > path_buf.len() {
            return Err(TarError::PathTooLong);
        }
        path_buf[..prefix.len()].copy_from_slice(prefix);
        path_len = prefix.len();
        if path_buf[path_len - 1] != b'/' {
            path_buf[path_len] = b'/';
            path_len += 1;
        }
    }
    if path_len + name.len() > path_buf.len() {
        return Err(TarError::PathTooLong);
    }
    path_buf[path_len..path_len + name.len()].copy_from_slice(name);
    path_len += name.len();

    Ok(Some(TarHeader {
        path_buf,
        path_len,
        size,
        typeflag,
    }))
}

fn normalize_path(p: &str) -> &str {
    p.strip_prefix("./").unwrap_or(p).trim_start_matches('/')
}

/// Locate a regular file by path inside a POSIX `ustar` archive and return its exact byte slice.
pub fn find_file<'a>(archive: &'a [u8], target_path: &str) -> Result<&'a [u8], TarError> {
    let want = normalize_path(target_path);
    let mut offset = 0usize;

    while offset + TAR_BLOCK_SIZE <= archive.len() {
        let block: &[u8; TAR_BLOCK_SIZE] = archive[offset..offset + TAR_BLOCK_SIZE]
            .try_into()
            .map_err(|_| TarError::TruncatedArchive)?;
        let Some(hdr) = parse_ustar_header(block)? else {
            break;
        };
        let data_start = offset + TAR_BLOCK_SIZE;
        let data_end = data_start
            .checked_add(hdr.size)
            .ok_or(TarError::TruncatedArchive)?;
        if data_end > archive.len() {
            return Err(TarError::TruncatedArchive);
        }

        if hdr.is_regular_file() && normalize_path(hdr.path_str()) == want {
            return Ok(&archive[data_start..data_end]);
        }

        let padded = (hdr.size + TAR_BLOCK_SIZE - 1) & !(TAR_BLOCK_SIZE - 1);
        offset = data_start
            .checked_add(padded)
            .ok_or(TarError::TruncatedArchive)?;
    }

    Err(TarError::FileNotFound)
}

/// Count the total number of valid regular files inside a POSIX `ustar` archive.
pub fn count_regular_files(archive: &[u8]) -> Result<usize, TarError> {
    let mut count = 0usize;
    let mut offset = 0usize;

    while offset + TAR_BLOCK_SIZE <= archive.len() {
        let block: &[u8; TAR_BLOCK_SIZE] = archive[offset..offset + TAR_BLOCK_SIZE]
            .try_into()
            .map_err(|_| TarError::TruncatedArchive)?;
        let Some(hdr) = parse_ustar_header(block)? else {
            break;
        };
        let data_start = offset + TAR_BLOCK_SIZE;
        let data_end = data_start
            .checked_add(hdr.size)
            .ok_or(TarError::TruncatedArchive)?;
        if data_end > archive.len() {
            return Err(TarError::TruncatedArchive);
        }
        if hdr.is_regular_file() {
            count += 1;
        }
        let padded = (hdr.size + TAR_BLOCK_SIZE - 1) & !(TAR_BLOCK_SIZE - 1);
        offset = data_start
            .checked_add(padded)
            .ok_or(TarError::TruncatedArchive)?;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_octal(dst: &mut [u8], val: usize) {
        let width = dst.len() - 1;
        let mut n = val;
        for i in (0..width).rev() {
            dst[i] = b'0' + (n & 7) as u8;
            n >>= 3;
        }
        dst[width] = 0;
    }

    fn build_ustar_entry(prefix: &str, name: &str, payload: &[u8]) -> Vec<u8> {
        let mut hdr = [0u8; TAR_BLOCK_SIZE];
        hdr[..name.len()].copy_from_slice(name.as_bytes());
        write_octal(&mut hdr[100..108], 0o644);
        write_octal(&mut hdr[124..136], payload.len());
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        if !prefix.is_empty() {
            hdr[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        }
        let sum = compute_ustar_checksum(&hdr);
        write_octal(&mut hdr[148..155], sum);
        hdr[155] = b' ';

        let mut out = Vec::new();
        out.extend_from_slice(&hdr);
        out.extend_from_slice(payload);
        let rem = payload.len() % TAR_BLOCK_SIZE;
        if rem != 0 {
            out.resize(out.len() + (TAR_BLOCK_SIZE - rem), 0);
        }
        out
    }

    #[test]
    fn parses_ustar_archive_prefix_and_rejects_corruption() {
        let mut archive = Vec::new();
        archive.extend_from_slice(&build_ustar_entry("bin", "hello.elf", b"\x7fELFhello"));
        archive.extend_from_slice(&build_ustar_entry("", "./bin/other.bin", b"mahi-stage5"));
        archive.extend_from_slice(&[0u8; TAR_BLOCK_SIZE * 2]);

        assert_eq!(count_regular_files(&archive).unwrap(), 2);
        assert_eq!(find_file(&archive, "bin/hello.elf").unwrap(), b"\x7fELFhello");
        assert_eq!(find_file(&archive, "/bin/other.bin").unwrap(), b"mahi-stage5");
        assert_eq!(find_file(&archive, "bin/missing.elf"), Err(TarError::FileNotFound));

        // Corrupt a header byte -> checksum mismatch
        let mut bad = archive.clone();
        bad[0] ^= 0xFF;
        assert_eq!(find_file(&bad, "bin/hello.elf"), Err(TarError::ChecksumMismatch));
    }
}
