//! Pure `#![forbid(unsafe_code)]` address-ordered free-list heap allocator with coalescing.
//!
//! Operates on byte offsets over a contiguous backing region (no raw pointers in `mahi-arch`).
//! The bare-metal `mahi-kernel` wraps this with a spin-locked `GlobalAlloc` over a
//! RW+NX heap region flanked by unmapped 4 KiB guard pages.
//!
//! Design properties:
//! - Handles arbitrary power-of-two alignments (from 1 byte up to page alignment).
//! - Address-sorted free list with immediate left + right neighbor coalescing on deallocation.
//! - Rejects overlapping/double-free and out-of-bounds frees cleanly.

/// Minimum allocation granularity in bytes (16 bytes for x86_64 ABI alignment).
pub const MIN_BLOCK_ALIGN: usize = 16;

/// Maximum number of tracked free intervals (fixed capacity, zero dynamic metadata allocation).
pub const MAX_FREE_BLOCKS: usize = 1024;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HeapError {
    ZeroSize,
    InvalidAlignment(usize),
    OutOfBounds,
    DoubleFree,
    FragmentationTableFull,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct HeapStats {
    pub total_bytes: usize,
    pub free_bytes: usize,
    pub used_bytes: usize,
    pub free_block_count: usize,
    pub alloc_count: usize,
    pub dealloc_count: usize,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct FreeBlock {
    offset: usize,
    size: usize,
}

#[inline]
const fn align_up(val: usize, align: usize) -> Option<usize> {
    let mask = align - 1;
    match val.checked_add(mask) {
        Some(v) => Some(v & !mask),
        None => None,
    }
}

/// First-fit address-ordered coalescing heap metadata engine (`#![forbid(unsafe_code)]`).
pub struct FreeListHeap {
    total_bytes: usize,
    blocks: [FreeBlock; MAX_FREE_BLOCKS],
    block_count: usize,
    free_bytes: usize,
    alloc_count: usize,
    dealloc_count: usize,
}

impl FreeListHeap {
    /// Create an uninitialized empty heap (all allocations return `None` until `init`).
    pub const fn new_uninitialized() -> Self {
        Self {
            total_bytes: 0,
            blocks: [FreeBlock { offset: 0, size: 0 }; MAX_FREE_BLOCKS],
            block_count: 0,
            free_bytes: 0,
            alloc_count: 0,
            dealloc_count: 0,
        }
    }

    /// Initialize with a contiguous byte arena of `total_bytes` (offset `0..total_bytes`).
    pub fn init(&mut self, total_bytes: usize) -> Result<(), HeapError> {
        if total_bytes < MIN_BLOCK_ALIGN {
            return Err(HeapError::ZeroSize);
        }
        let aligned_total = total_bytes & !(MIN_BLOCK_ALIGN - 1);
        self.total_bytes = aligned_total;
        self.blocks[0] = FreeBlock {
            offset: 0,
            size: aligned_total,
        };
        self.block_count = 1;
        self.free_bytes = aligned_total;
        self.alloc_count = 0;
        self.dealloc_count = 0;
        Ok(())
    }

    /// Allocate a block of at least `size` bytes aligned to `align` (relative to a page-aligned base).
    ///
    /// Returns the `(offset, actual_size)` within the heap backing region.
    pub fn allocate(&mut self, size: usize, align: usize) -> Result<(usize, usize), HeapError> {
        if size == 0 {
            return Err(HeapError::ZeroSize);
        }
        if !align.is_power_of_two() {
            return Err(HeapError::InvalidAlignment(align));
        }

        let eff_align = align.max(MIN_BLOCK_ALIGN);
        let eff_size = align_up(size, MIN_BLOCK_ALIGN).ok_or(HeapError::OutOfBounds)?;

        for i in 0..self.block_count {
            let blk = self.blocks[i];
            let Some(aligned_off) = align_up(blk.offset, eff_align) else {
                continue;
            };
            let prefix = aligned_off - blk.offset;
            let Some(needed_end) = aligned_off.checked_add(eff_size) else {
                continue;
            };
            let blk_end = blk.offset + blk.size;
            if needed_end > blk_end {
                continue;
            }
            let suffix = blk_end - needed_end;

            // Update free-block array in place (0, 1, or 2 replacement intervals).
            match (prefix > 0, suffix > 0) {
                (false, false) => {
                    self.remove_block(i);
                }
                (true, false) => {
                    self.blocks[i] = FreeBlock {
                        offset: blk.offset,
                        size: prefix,
                    };
                }
                (false, true) => {
                    self.blocks[i] = FreeBlock {
                        offset: needed_end,
                        size: suffix,
                    };
                }
                (true, true) => {
                    if self.block_count >= MAX_FREE_BLOCKS {
                        return Err(HeapError::FragmentationTableFull);
                    }
                    self.blocks[i] = FreeBlock {
                        offset: blk.offset,
                        size: prefix,
                    };
                    self.insert_block(
                        i + 1,
                        FreeBlock {
                            offset: needed_end,
                            size: suffix,
                        },
                    );
                }
            }

            self.free_bytes -= eff_size;
            self.alloc_count += 1;
            return Ok((aligned_off, eff_size));
        }

        Err(HeapError::OutOfBounds)
    }

    /// Return a previously allocated block `(offset, size)` and coalesce with neighbors.
    pub fn deallocate(&mut self, offset: usize, size: usize) -> Result<(), HeapError> {
        if size == 0 {
            return Err(HeapError::ZeroSize);
        }
        let eff_size = align_up(size, MIN_BLOCK_ALIGN).ok_or(HeapError::OutOfBounds)?;
        let end = offset.checked_add(eff_size).ok_or(HeapError::OutOfBounds)?;
        if end > self.total_bytes || offset % MIN_BLOCK_ALIGN != 0 {
            return Err(HeapError::OutOfBounds);
        }

        // Find sorted insertion position by offset.
        let mut pos = 0;
        while pos < self.block_count && self.blocks[pos].offset < offset {
            pos += 1;
        }

        // Reject overlaps / double frees against left and right neighbors.
        if pos > 0 {
            let left = self.blocks[pos - 1];
            if left.offset + left.size > offset {
                return Err(HeapError::DoubleFree);
            }
        }
        if pos < self.block_count {
            let right = self.blocks[pos];
            if end > right.offset {
                return Err(HeapError::DoubleFree);
            }
        }

        let merge_left = pos > 0 && self.blocks[pos - 1].offset + self.blocks[pos - 1].size == offset;
        let merge_right = pos < self.block_count && end == self.blocks[pos].offset;

        match (merge_left, merge_right) {
            (true, true) => {
                let right_size = self.blocks[pos].size;
                self.blocks[pos - 1].size += eff_size + right_size;
                self.remove_block(pos);
            }
            (true, false) => {
                self.blocks[pos - 1].size += eff_size;
            }
            (false, true) => {
                self.blocks[pos].offset = offset;
                self.blocks[pos].size += eff_size;
            }
            (false, false) => {
                if self.block_count >= MAX_FREE_BLOCKS {
                    return Err(HeapError::FragmentationTableFull);
                }
                self.insert_block(
                    pos,
                    FreeBlock {
                        offset,
                        size: eff_size,
                    },
                );
            }
        }

        self.free_bytes += eff_size;
        self.dealloc_count += 1;
        Ok(())
    }

    #[inline]
    pub fn stats(&self) -> HeapStats {
        HeapStats {
            total_bytes: self.total_bytes,
            free_bytes: self.free_bytes,
            used_bytes: self.total_bytes.saturating_sub(self.free_bytes),
            free_block_count: self.block_count,
            alloc_count: self.alloc_count,
            dealloc_count: self.dealloc_count,
        }
    }

    fn insert_block(&mut self, index: usize, blk: FreeBlock) {
        for j in (index..self.block_count).rev() {
            self.blocks[j + 1] = self.blocks[j];
        }
        self.blocks[index] = blk;
        self.block_count += 1;
    }

    fn remove_block(&mut self, index: usize) {
        for j in index..self.block_count - 1 {
            self.blocks[j] = self.blocks[j + 1];
        }
        self.block_count -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocates_respecting_alignment_and_coalesces_on_free() {
        let mut heap = FreeListHeap::new_uninitialized();
        heap.init(64 * 1024).unwrap();

        let (a_off, a_sz) = heap.allocate(24, 8).unwrap();
        let (b_off, b_sz) = heap.allocate(100, 64).unwrap();
        let (c_off, c_sz) = heap.allocate(4096, 4096).unwrap();

        assert_eq!(a_off % MIN_BLOCK_ALIGN, 0);
        assert_eq!(b_off % 64, 0);
        assert_eq!(c_off % 4096, 0);
        assert!(a_off + a_sz <= b_off);
        assert!(b_off + b_sz <= c_off);

        // Free out of order (middle, then edges) to exercise left+right coalescing
        heap.deallocate(b_off, b_sz).unwrap();
        heap.deallocate(a_off, a_sz).unwrap();
        heap.deallocate(c_off, c_sz).unwrap();

        let st = heap.stats();
        assert_eq!(st.free_bytes, 64 * 1024);
        assert_eq!(st.used_bytes, 0);
        assert_eq!(st.free_block_count, 1);

        // Full arena can be allocated as one contiguous block again
        let (full_off, full_sz) = heap.allocate(64 * 1024, 4096).unwrap();
        assert_eq!(full_off, 0);
        assert_eq!(full_sz, 64 * 1024);
        assert_eq!(heap.allocate(16, 16), Err(HeapError::OutOfBounds));
    }

    #[test]
    fn rejects_double_free_and_invalid_alignment() {
        let mut heap = FreeListHeap::new_uninitialized();
        heap.init(4096).unwrap();

        assert_eq!(heap.allocate(32, 3), Err(HeapError::InvalidAlignment(3)));
        let (off, sz) = heap.allocate(128, 16).unwrap();
        heap.deallocate(off, sz).unwrap();
        assert_eq!(heap.deallocate(off, sz), Err(HeapError::DoubleFree));
    }
}
