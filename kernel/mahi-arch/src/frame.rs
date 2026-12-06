//! Physical 4 KiB frame allocator initialized from the UEFI 2.10 memory map.
//!
//! Primary references:
//! - UEFI Specification Version 2.10, Section 7.2 (`EFI_MEMORY_DESCRIPTOR`, Table 7-5 / Table 7-6):
//!   `EfiConventionalMemory` (7), `EfiBootServicesCode` (3), and `EfiBootServicesData` (4)
//!   become usable OS RAM after `ExitBootServices` succeeds.
//!
//! Design choices:
//! - Fail-closed bitmap: every frame starts marked allocated (`1`) and only verified usable
//!   UEFI RAM at or above `MIN_ALLOCATABLE_ADDR` (1 MiB) is marked free (`0`).
//! - Explicit reservation ranges protect the kernel PE image, active boot stack, and
//!   firmware/ACPI regions before the first allocation is ever served.
//! - Zero `unsafe` code (`#![forbid(unsafe_code)]` inherited from `mahi-arch`).

use crate::uefi_abi::{MemoryMapError, MemoryMapIter, UEFI_PAGE_SIZE};

/// Architectural 4 KiB page / physical frame size on x86_64.
pub const PAGE_SIZE: u64 = UEFI_PAGE_SIZE;

/// Reserve the entire low 1 MiB (null frame 0, real-mode IVT/BDA, legacy BIOS/VGA area).
pub const MIN_ALLOCATABLE_ADDR: u64 = 0x10_0000;

/// A 4 KiB-aligned physical memory frame.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PhysFrame {
    start_addr: u64,
}

impl PhysFrame {
    /// Construct a `PhysFrame` from a 4 KiB-aligned physical address.
    #[inline]
    pub const fn from_start_address(addr: u64) -> Result<Self, FrameAllocError> {
        if addr % PAGE_SIZE != 0 {
            return Err(FrameAllocError::MisalignedAddress(addr));
        }
        Ok(Self { start_addr: addr })
    }

    /// Construct a `PhysFrame` from a frame index (`index * 4096`).
    #[inline]
    pub const fn from_index(index: usize) -> Option<Self> {
        match (index as u64).checked_mul(PAGE_SIZE) {
            Some(start_addr) => Some(Self { start_addr }),
            None => None,
        }
    }

    #[inline]
    pub const fn start_address(self) -> u64 {
        self.start_addr
    }

    #[inline]
    pub const fn index(self) -> usize {
        (self.start_addr / PAGE_SIZE) as usize
    }
}

/// Errors produced by physical frame allocator initialization or deallocation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FrameAllocError {
    InvalidMemoryMap(MemoryMapError),
    MisalignedAddress(u64),
    OutOfRange(u64),
    DoubleFree(u64),
    ReservedLowMemory(u64),
}

/// Accounting snapshot for diagnostics and tests.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameStats {
    pub tracked_capacity_frames: usize,
    pub usable_initial_frames: usize,
    pub free_frames: usize,
    pub allocated_frames: usize,
    pub highest_usable_phys: u64,
}

/// Fixed-capacity bitmap physical frame allocator (`WORDS * 64` frames).
///
/// With `WORDS = 4096` (32 KiB static storage), this tracks up to 262,144 frames (1 GiB).
/// Bit value `1` = allocated/reserved/unavailable; bit value `0` = free.
pub struct BitmapFrameAllocator<const WORDS: usize> {
    bitmap: [u64; WORDS],
    next_word_hint: usize,
    usable_initial_frames: usize,
    free_frames: usize,
    allocated_frames: usize,
    highest_usable_phys: u64,
}

impl<const WORDS: usize> BitmapFrameAllocator<WORDS> {
    /// Total number of 4 KiB frames tracked by this bitmap instance.
    pub const CAPACITY_FRAMES: usize = WORDS * 64;

    /// Construct an empty fail-closed allocator (every frame marked allocated/unavailable).
    pub const fn new_empty() -> Self {
        Self {
            bitmap: [u64::MAX; WORDS],
            next_word_hint: 0,
            usable_initial_frames: 0,
            free_frames: 0,
            allocated_frames: 0,
            highest_usable_phys: 0,
        }
    }

    /// Initialize from a raw UEFI 2.10 memory map and explicit reserved physical ranges `[start, end)`.
    pub fn init_from_uefi_memory_map(
        &mut self,
        map_bytes: &[u8],
        descriptor_size: usize,
        reserved_ranges: &[(u64, u64)],
    ) -> Result<FrameStats, FrameAllocError> {
        // Reset to fail-closed state: all frames marked unavailable (1).
        for word in &mut self.bitmap {
            *word = u64::MAX;
        }
        self.next_word_hint = 0;
        self.usable_initial_frames = 0;
        self.free_frames = 0;
        self.allocated_frames = 0;
        self.highest_usable_phys = 0;

        let iter = MemoryMapIter::new(map_bytes, descriptor_size)
            .map_err(FrameAllocError::InvalidMemoryMap)?;

        for desc in iter {
            let Some(mem_type) = desc.memory_type() else {
                continue;
            };
            if !mem_type.is_usable_after_exit() {
                continue;
            }
            let Some(byte_len) = desc.byte_len() else {
                return Err(FrameAllocError::InvalidMemoryMap(
                    MemoryMapError::InvalidDescriptorRange,
                ));
            };
            let Some(end) = desc.physical_start.checked_add(byte_len) else {
                return Err(FrameAllocError::InvalidMemoryMap(
                    MemoryMapError::InvalidDescriptorRange,
                ));
            };
            if end > self.highest_usable_phys {
                self.highest_usable_phys = end;
            }

            let start = desc.physical_start.max(MIN_ALLOCATABLE_ADDR);
            if start >= end {
                continue;
            }
            // Align start up and end down to 4 KiB frame boundaries (defensive against malformed firmware).
            let aligned_start = (start + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
            let aligned_end = end & !(PAGE_SIZE - 1);
            if aligned_start >= aligned_end {
                continue;
            }

            let first_idx = (aligned_start / PAGE_SIZE) as usize;
            let last_idx = ((aligned_end / PAGE_SIZE) as usize).min(Self::CAPACITY_FRAMES);
            for idx in first_idx..last_idx {
                if self.is_bit_set(idx) {
                    self.clear_bit(idx);
                    self.free_frames += 1;
                }
            }
        }

        // Apply explicit kernel/stack/buffer reservations before counting initial usable frames.
        for &(start, end) in reserved_ranges {
            self.reserve_range(start, end);
        }

        self.usable_initial_frames = self.free_frames;
        self.allocated_frames = 0;
        Ok(self.stats())
    }

    /// Mark all 4 KiB frames overlapping physical byte range `[start, end)` as reserved/allocated.
    pub fn reserve_range(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        let first_idx = (start / PAGE_SIZE) as usize;
        let end_aligned = end.saturating_add(PAGE_SIZE - 1) / PAGE_SIZE;
        let last_idx = (end_aligned as usize).min(Self::CAPACITY_FRAMES);
        for idx in first_idx..last_idx {
            if !self.is_bit_set(idx) {
                self.set_bit(idx);
                self.free_frames = self.free_frames.saturating_sub(1);
            }
        }
    }

    /// Allocate a single free 4 KiB physical frame.
    pub fn allocate_frame(&mut self) -> Option<PhysFrame> {
        if self.free_frames == 0 || WORDS == 0 {
            return None;
        }

        for offset in 0..WORDS {
            let word_idx = (self.next_word_hint + offset) % WORDS;
            let word = self.bitmap[word_idx];
            if word != u64::MAX {
                let bit = (!word).trailing_zeros() as usize;
                let frame_idx = word_idx * 64 + bit;
                self.bitmap[word_idx] = word | (1u64 << bit);
                self.next_word_hint = word_idx;
                self.free_frames -= 1;
                self.allocated_frames += 1;
                return PhysFrame::from_index(frame_idx);
            }
        }
        None
    }

    /// Return a previously allocated 4 KiB frame back to the free pool.
    pub fn deallocate_frame(&mut self, frame: PhysFrame) -> Result<(), FrameAllocError> {
        let addr = frame.start_address();
        if addr < MIN_ALLOCATABLE_ADDR {
            return Err(FrameAllocError::ReservedLowMemory(addr));
        }
        let idx = frame.index();
        if idx >= Self::CAPACITY_FRAMES {
            return Err(FrameAllocError::OutOfRange(addr));
        }
        if !self.is_bit_set(idx) {
            return Err(FrameAllocError::DoubleFree(addr));
        }
        self.clear_bit(idx);
        let word_idx = idx / 64;
        if word_idx < self.next_word_hint {
            self.next_word_hint = word_idx;
        }
        self.free_frames += 1;
        self.allocated_frames = self.allocated_frames.saturating_sub(1);
        Ok(())
    }

    /// Check whether a given physical frame is currently free (`false` = reserved/allocated).
    #[inline]
    pub fn is_frame_free(&self, frame: PhysFrame) -> bool {
        let idx = frame.index();
        idx < Self::CAPACITY_FRAMES && !self.is_bit_set(idx)
    }

    #[inline]
    pub fn stats(&self) -> FrameStats {
        FrameStats {
            tracked_capacity_frames: Self::CAPACITY_FRAMES,
            usable_initial_frames: self.usable_initial_frames,
            free_frames: self.free_frames,
            allocated_frames: self.allocated_frames,
            highest_usable_phys: self.highest_usable_phys,
        }
    }

    #[inline]
    fn is_bit_set(&self, idx: usize) -> bool {
        (self.bitmap[idx / 64] & (1u64 << (idx % 64))) != 0
    }

    #[inline]
    fn set_bit(&mut self, idx: usize) {
        self.bitmap[idx / 64] |= 1u64 << (idx % 64);
    }

    #[inline]
    fn clear_bit(&mut self, idx: usize) {
        self.bitmap[idx / 64] &= !(1u64 << (idx % 64));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uefi_abi::MemoryType;

    fn push_desc(ty: MemoryType, phys: u64, pages: u64, stride: usize, out: &mut Vec<u8>) {
        let start = out.len();
        out.resize(start + stride, 0);
        out[start..start + 4].copy_from_slice(&(ty as u32).to_le_bytes());
        out[start + 8..start + 16].copy_from_slice(&phys.to_le_bytes());
        out[start + 16..start + 24].copy_from_slice(&phys.to_le_bytes());
        out[start + 24..start + 32].copy_from_slice(&pages.to_le_bytes());
    }

    #[test]
    fn excludes_low_1mib_and_reserved_ranges_and_reuses_freed_frames() {
        let mut map = Vec::new();
        // Low memory below 1 MiB must never be handed out even if marked Conventional.
        push_desc(MemoryType::ConventionalMemory, 0x0, 256, 48, &mut map);
        // 16 usable frames at 0x10_0000..0x11_0000
        push_desc(MemoryType::ConventionalMemory, 0x10_0000, 16, 48, &mut map);
        // 4 reclaimable BootServicesData frames at 0x12_0000..0x12_4000
        push_desc(MemoryType::BootServicesData, 0x12_0000, 4, 48, &mut map);
        // Non-usable RuntimeServicesData must remain unavailable
        push_desc(MemoryType::RuntimeServicesData, 0x13_0000, 8, 48, &mut map);

        // Reserve 4 frames in the middle of the conventional region (simulating kernel image)
        let reserved = [(0x10_4000, 0x10_8000)];
        let mut alloc = BitmapFrameAllocator::<16>::new_empty(); // 1024 frames = 4 MiB tracked
        let stats = alloc
            .init_from_uefi_memory_map(&map, 48, &reserved)
            .expect("valid UEFI memory map");

        assert_eq!(stats.free_frames, 16 - 4 + 4);
        assert!(!alloc.is_frame_free(PhysFrame::from_start_address(0x0).unwrap()));
        assert!(!alloc.is_frame_free(PhysFrame::from_start_address(0x10_4000).unwrap()));
        assert!(!alloc.is_frame_free(PhysFrame::from_start_address(0x13_0000).unwrap()));

        let mut allocated = Vec::new();
        while let Some(f) = alloc.allocate_frame() {
            assert!(f.start_address() >= MIN_ALLOCATABLE_ADDR);
            assert!(f.start_address() < 0x10_4000 || f.start_address() >= 0x10_8000);
            allocated.push(f);
        }
        assert_eq!(allocated.len(), 16);
        assert_eq!(alloc.stats().free_frames, 0);
        assert_eq!(alloc.allocate_frame(), None);

        // Deallocate and reject double-free
        let f0 = allocated[0];
        alloc.deallocate_frame(f0).expect("first free succeeds");
        assert_eq!(
            alloc.deallocate_frame(f0),
            Err(FrameAllocError::DoubleFree(f0.start_address()))
        );
        // Reallocate returns the freed frame
        assert_eq!(alloc.allocate_frame(), Some(f0));
    }

    #[test]
    fn rejects_low_memory_and_out_of_range_frees() {
        let mut alloc = BitmapFrameAllocator::<8>::new_empty(); // 512 frames = 2 MiB
        assert_eq!(
            alloc.deallocate_frame(PhysFrame::from_start_address(0x1000).unwrap()),
            Err(FrameAllocError::ReservedLowMemory(0x1000))
        );
        assert_eq!(
            alloc.deallocate_frame(PhysFrame::from_start_address(0x40_0000).unwrap()),
            Err(FrameAllocError::OutOfRange(0x40_0000))
        );
        assert_eq!(
            PhysFrame::from_start_address(0x1001),
            Err(FrameAllocError::MisalignedAddress(0x1001))
        );
    }
}
