//! x86_64 4-level paging primitives, W^X enforcement, guard pages, and `#PF` error decoding.
//!
//! Primary references:
//! - Intel SDM Vol. 3A, Section 4.5 (4-Level Paging and 5-Level Paging):
//!   - Figure 4-8 (Linear-Address Translation to a 4-KByte Page Using 4-Level Paging)
//!   - Table 4-14 (Format of a PML4 Entry that References a Page-Directory-Pointer Table)
//!   - Table 4-15 / Table 4-16 (Format of a Page-Directory-Pointer-Table Entry)
//!   - Table 4-17 / Table 4-18 (Format of a Page-Directory Entry)
//!   - Table 4-19 (Format of a Page-Table Entry that Maps a 4-KByte Page)
//! - Intel SDM Vol. 3A, Section 4.6 (Access Rights — R/W, U/S, CR0.WP, IA32_EFER.NXE, XD bit 63)
//! - Intel SDM Vol. 3A, Section 4.7 (Page-Fault Exceptions — Figure 4-12 error code bits)

use crate::frame::{PhysFrame, PAGE_SIZE};

/// Number of 8-byte entries in a 4 KiB x86_64 paging-structure table (512 * 8 = 4096 bytes).
pub const ENTRIES_PER_TABLE: usize = 512;

/// Physical address field mask in 4-level paging entries: bits `51:12`
/// (Intel SDM Vol. 3A Tables 4-14, 4-16, 4-18, 4-19; MAXPHYADDR <= 52).
pub const PHYS_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Bitmask constants for x86_64 4-level page-table entries (Intel SDM Vol. 3A Tables 4-14..4-19).
pub mod flags {
    /// Bit 0 — Present (`P`).
    pub const PRESENT: u64 = 1 << 0;
    /// Bit 1 — Read/Write (`R/W`): 0 = read-only, 1 = read/write.
    pub const WRITABLE: u64 = 1 << 1;
    /// Bit 2 — User/Supervisor (`U/S`): 0 = supervisor-only (CPL 0..2), 1 = user-accessible.
    pub const USER: u64 = 1 << 2;
    /// Bit 3 — Page-level Write-Through (`PWT`).
    pub const WRITE_THROUGH: u64 = 1 << 3;
    /// Bit 4 — Page-level Cache Disable (`PCD`).
    pub const CACHE_DISABLE: u64 = 1 << 4;
    /// Bit 5 — Accessed (`A`, set by CPU).
    pub const ACCESSED: u64 = 1 << 5;
    /// Bit 6 — Dirty (`D`, set by CPU on leaf write).
    pub const DIRTY: u64 = 1 << 6;
    /// Bit 7 — Page Size (`PS` in PDPTE/PDE for 1 GiB / 2 MiB huge pages; `PAT` in 4 KiB PTE).
    pub const HUGE_PAGE: u64 = 1 << 7;
    /// Bit 8 — Global (`G`, leaf entries when `CR4.PGE = 1`).
    pub const GLOBAL: u64 = 1 << 8;
    /// Bit 63 — Execute-Disable (`XD` / `NX`, requires `IA32_EFER.NXE = 1`, Intel SDM §4.6).
    pub const NO_EXECUTE: u64 = 1 << 63;
}

/// Strict W^X leaf page permissions for Mahi kernel mappings.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PagePermissions {
    /// Supervisor Read + Execute (`P | !RW | !US | !XD`).
    KernelCode,
    /// Supervisor Read-Only, Non-Executable (`P | !RW | !US | XD`).
    KernelRoData,
    /// Supervisor Read + Write, Non-Executable (`P | RW | !US | XD`).
    KernelData,
    /// Supervisor Read + Write, Uncacheable MMIO, Non-Executable (`P | RW | PWT | PCD | XD`).
    KernelMmio,
    /// User (Ring 3) Read + Execute (`P | !RW | US | !XD`).
    UserCode,
    /// User (Ring 3) Read-Only, Non-Executable (`P | !RW | US | XD`).
    UserRoData,
    /// User (Ring 3) Read + Write, Non-Executable (`P | RW | US | XD`).
    UserData,
}

impl PagePermissions {
    /// Returns true if this permission preset grants Ring-3 (`U/S = 1`) access.
    #[inline]
    pub const fn is_user(self) -> bool {
        matches!(self, Self::UserCode | Self::UserRoData | Self::UserData)
    }

    /// Convert a W^X permission preset into raw Intel SDM Table 4-19 PTE flag bits.
    #[inline]
    pub const fn to_pte_flags(self) -> u64 {
        match self {
            Self::KernelCode => flags::PRESENT,
            Self::KernelRoData => flags::PRESENT | flags::NO_EXECUTE,
            Self::KernelData => flags::PRESENT | flags::WRITABLE | flags::NO_EXECUTE,
            Self::KernelMmio => {
                flags::PRESENT
                    | flags::WRITABLE
                    | flags::WRITE_THROUGH
                    | flags::CACHE_DISABLE
                    | flags::NO_EXECUTE
            }
            Self::UserCode => flags::PRESENT | flags::USER,
            Self::UserRoData => flags::PRESENT | flags::USER | flags::NO_EXECUTE,
            Self::UserData => flags::PRESENT | flags::WRITABLE | flags::USER | flags::NO_EXECUTE,
        }
    }

    /// Construct validated W^X leaf flags from boolean `(writable, executable, user)`.
    ///
    /// Enforces Write-XOR-Execute: `writable && executable` is unconditionally rejected.
    pub const fn validated_leaf_flags(
        writable: bool,
        executable: bool,
        user: bool,
    ) -> Result<u64, PagingError> {
        if writable && executable {
            return Err(PagingError::WxViolation);
        }
        let mut f = flags::PRESENT;
        if writable {
            f |= flags::WRITABLE;
        }
        if user {
            f |= flags::USER;
        }
        if !executable {
            f |= flags::NO_EXECUTE;
        }
        Ok(f)
    }
}

/// Errors returned by 4-level page-table operations and validation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PagingError {
    /// Attempted to map a page with both `WRITABLE` and executable (`!NO_EXECUTE`) permissions.
    WxViolation,
    /// Linear address is not 48-bit canonical (Intel SDM Vol. 3A §3.3.7.1 / §4.5).
    NonCanonicalAddress(u64),
    /// Virtual or physical address is not 4 KiB page-aligned.
    MisalignedAddress(u64),
    /// Physical address exceeds 52-bit architectural limit (`PHYS_ADDR_MASK`).
    PhysicalAddressOutOfRange(u64),
    /// Leaf virtual page is already mapped (must unmap explicitly before remapping).
    AlreadyMapped(u64),
    /// Encountered a huge page (`PS=1`) where a 4 KiB sub-table was expected.
    UnexpectedHugePage(u64),
    /// Requested virtual page is not mapped.
    NotMapped(u64),
    /// Physical frame allocator ran out of frames for intermediate page tables.
    OutOfFrames,
    /// Attempted to map a Ring-3 (`U/S = 1`) page through a supervisor-only intermediate table.
    UserMappingInKernelTable(u64),
}

/// Check whether `va` is a valid 48-bit canonical linear address (Intel SDM Vol. 3A §4.5).
///
/// Bits `63:48` must all equal bit `47`.
#[inline]
pub const fn is_canonical_4level(va: u64) -> bool {
    let sign = (va >> 47) & 1;
    let upper = va >> 48;
    if sign == 0 {
        upper == 0
    } else {
        upper == 0xFFFF
    }
}

/// Decomposed 9-bit indices for 4-level x86_64 paging (Intel SDM Vol. 3A Figure 4-8).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct VirtIndices {
    pub pml4: usize,
    pub pdpt: usize,
    pub pd: usize,
    pub pt: usize,
    pub offset: usize,
}

impl VirtIndices {
    /// Extract 4-level translation indices after validating canonical form.
    #[inline]
    pub const fn from_virt(va: u64) -> Result<Self, PagingError> {
        if !is_canonical_4level(va) {
            return Err(PagingError::NonCanonicalAddress(va));
        }
        Ok(Self {
            pml4: ((va >> 39) & 0x1FF) as usize,
            pdpt: ((va >> 30) & 0x1FF) as usize,
            pd: ((va >> 21) & 0x1FF) as usize,
            pt: ((va >> 12) & 0x1FF) as usize,
            offset: (va & 0xFFF) as usize,
        })
    }
}

/// A single 64-bit entry in PML4, PDPT, PD, or PT (Intel SDM Vol. 3A Tables 4-14..4-19).
#[repr(transparent)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PageTableEntry(u64);

impl PageTableEntry {
    pub const EMPTY: Self = Self(0);

    #[inline]
    pub const fn new_table(next_table_frame: PhysFrame, user: bool) -> Result<Self, PagingError> {
        let addr = next_table_frame.start_address();
        if (addr & !PHYS_ADDR_MASK) != 0 {
            return Err(PagingError::PhysicalAddressOutOfRange(addr));
        }
        // Intermediate table entries remain permissive on R/W and !XD so leaf PTEs
        // control per-page W^X permissions cleanly (Intel SDM §4.6).
        let mut f = flags::PRESENT | flags::WRITABLE;
        if user {
            f |= flags::USER;
        }
        Ok(Self(addr | f))
    }

    #[inline]
    pub const fn new_leaf_4k(
        frame: PhysFrame,
        perms: PagePermissions,
    ) -> Result<Self, PagingError> {
        let addr = frame.start_address();
        if (addr & !PHYS_ADDR_MASK) != 0 {
            return Err(PagingError::PhysicalAddressOutOfRange(addr));
        }
        let leaf_flags = perms.to_pte_flags();
        // Defense-in-depth W^X invariant check.
        if (leaf_flags & flags::WRITABLE) != 0 && (leaf_flags & flags::NO_EXECUTE) == 0 {
            return Err(PagingError::WxViolation);
        }
        Ok(Self(addr | leaf_flags))
    }

    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn is_present(self) -> bool {
        (self.0 & flags::PRESENT) != 0
    }

    #[inline]
    pub const fn is_writable(self) -> bool {
        (self.0 & flags::WRITABLE) != 0
    }

    #[inline]
    pub const fn is_user(self) -> bool {
        (self.0 & flags::USER) != 0
    }

    #[inline]
    pub const fn is_no_execute(self) -> bool {
        (self.0 & flags::NO_EXECUTE) != 0
    }

    #[inline]
    pub const fn is_huge(self) -> bool {
        (self.0 & flags::HUGE_PAGE) != 0
    }

    /// True if this entry violates W^X (present, writable, and executable simultaneously).
    #[inline]
    pub const fn is_wx_violation(self) -> bool {
        self.is_present() && self.is_writable() && !self.is_no_execute()
    }

    #[inline]
    pub const fn frame_address(self) -> u64 {
        self.0 & PHYS_ADDR_MASK
    }

    #[inline]
    pub const fn frame(self) -> Option<PhysFrame> {
        if !self.is_present() {
            return None;
        }
        match PhysFrame::from_start_address(self.frame_address()) {
            Ok(f) => Some(f),
            Err(_) => None,
        }
    }
}

/// 4 KiB-aligned 512-entry x86_64 page table (PML4, PDPT, PD, or PT).
#[repr(C, align(4096))]
#[derive(Clone)]
pub struct PageTable {
    pub entries: [PageTableEntry; ENTRIES_PER_TABLE],
}

impl PageTable {
    pub const fn new_empty() -> Self {
        Self {
            entries: [PageTableEntry::EMPTY; ENTRIES_PER_TABLE],
        }
    }

    pub fn zero(&mut self) {
        for e in &mut self.entries {
            *e = PageTableEntry::EMPTY;
        }
    }
}

/// Result of translating a 4 KiB virtual address through a 4-level page table.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Translation {
    pub phys_addr: u64,
    pub leaf_entry: PageTableEntry,
}

/// Hardware-independent abstraction over physical page-table storage and frame allocation.
///
/// Implemented in host unit tests using a `Vec<PageTable>` and in `mahi-kernel` using
/// identity-mapped physical RAM + `BitmapFrameAllocator`.
pub trait PageTableMemory {
    fn alloc_zeroed_table(&mut self) -> Option<PhysFrame>;
    fn table_ref(&self, frame: PhysFrame) -> &PageTable;
    fn table_mut(&mut self, frame: PhysFrame) -> &mut PageTable;
}

/// Map a single 4 KiB virtual page `va` -> `phys_frame` with strict W^X `perms`.
pub fn map_4k<M: PageTableMemory>(
    mem: &mut M,
    pml4_frame: PhysFrame,
    va: u64,
    phys_frame: PhysFrame,
    perms: PagePermissions,
) -> Result<(), PagingError> {
    if va % PAGE_SIZE != 0 {
        return Err(PagingError::MisalignedAddress(va));
    }
    let idx = VirtIndices::from_virt(va)?;
    let leaf = PageTableEntry::new_leaf_4k(phys_frame, perms)?;
    let user = perms.is_user();

    let pdpt_frame = ensure_next_table(mem, pml4_frame, idx.pml4, user, va)?;
    let pd_frame = ensure_next_table(mem, pdpt_frame, idx.pdpt, user, va)?;
    let pt_frame = ensure_next_table(mem, pd_frame, idx.pd, user, va)?;

    let pt = mem.table_mut(pt_frame);
    if pt.entries[idx.pt].is_present() {
        return Err(PagingError::AlreadyMapped(va));
    }
    pt.entries[idx.pt] = leaf;
    Ok(())
}

/// Map or update a single 4 KiB page (used when refining W^X permissions on a sub-range).
pub fn map_or_update_4k<M: PageTableMemory>(
    mem: &mut M,
    pml4_frame: PhysFrame,
    va: u64,
    phys_frame: PhysFrame,
    perms: PagePermissions,
) -> Result<(), PagingError> {
    if va % PAGE_SIZE != 0 {
        return Err(PagingError::MisalignedAddress(va));
    }
    let idx = VirtIndices::from_virt(va)?;
    let leaf = PageTableEntry::new_leaf_4k(phys_frame, perms)?;
    let user = perms.is_user();

    let pdpt_frame = ensure_next_table(mem, pml4_frame, idx.pml4, user, va)?;
    let pd_frame = ensure_next_table(mem, pdpt_frame, idx.pdpt, user, va)?;
    let pt_frame = ensure_next_table(mem, pd_frame, idx.pd, user, va)?;

    mem.table_mut(pt_frame).entries[idx.pt] = leaf;
    Ok(())
}

/// Unmap a 4 KiB virtual page (for example, to carve out an explicit guard page).
pub fn unmap_4k<M: PageTableMemory>(
    mem: &mut M,
    pml4_frame: PhysFrame,
    va: u64,
) -> Result<PhysFrame, PagingError> {
    if va % PAGE_SIZE != 0 {
        return Err(PagingError::MisalignedAddress(va));
    }
    let idx = VirtIndices::from_virt(va)?;

    let pml4e = mem.table_ref(pml4_frame).entries[idx.pml4];
    let pdpt_frame = pml4e.frame().ok_or(PagingError::NotMapped(va))?;

    let pdpte = mem.table_ref(pdpt_frame).entries[idx.pdpt];
    if pdpte.is_huge() {
        return Err(PagingError::UnexpectedHugePage(va));
    }
    let pd_frame = pdpte.frame().ok_or(PagingError::NotMapped(va))?;

    let pde = mem.table_ref(pd_frame).entries[idx.pd];
    if pde.is_huge() {
        return Err(PagingError::UnexpectedHugePage(va));
    }
    let pt_frame = pde.frame().ok_or(PagingError::NotMapped(va))?;

    let pt = mem.table_mut(pt_frame);
    let old = pt.entries[idx.pt];
    let old_frame = old.frame().ok_or(PagingError::NotMapped(va))?;
    pt.entries[idx.pt] = PageTableEntry::EMPTY;
    Ok(old_frame)
}

/// Software walk of a 4-level page table verifying canonical form and returning physical address + leaf PTE.
pub fn translate_4k<M: PageTableMemory>(
    mem: &M,
    pml4_frame: PhysFrame,
    va: u64,
) -> Result<Translation, PagingError> {
    let idx = VirtIndices::from_virt(va)?;

    let pml4e = mem.table_ref(pml4_frame).entries[idx.pml4];
    let pdpt_frame = pml4e.frame().ok_or(PagingError::NotMapped(va))?;

    let pdpte = mem.table_ref(pdpt_frame).entries[idx.pdpt];
    if pdpte.is_huge() {
        return Err(PagingError::UnexpectedHugePage(va));
    }
    let pd_frame = pdpte.frame().ok_or(PagingError::NotMapped(va))?;

    let pde = mem.table_ref(pd_frame).entries[idx.pd];
    if pde.is_huge() {
        return Err(PagingError::UnexpectedHugePage(va));
    }
    let pt_frame = pde.frame().ok_or(PagingError::NotMapped(va))?;

    let pte = mem.table_ref(pt_frame).entries[idx.pt];
    let leaf_frame = pte.frame().ok_or(PagingError::NotMapped(va))?;
    Ok(Translation {
        phys_addr: leaf_frame.start_address() | (idx.offset as u64),
        leaf_entry: pte,
    })
}

/// Layout descriptor for a virtual region flanked by unmapped 4 KiB lower/upper guard pages.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GuardedRegion {
    pub lower_guard_va: u64,
    pub usable_start_va: u64,
    pub usable_end_va: u64,
    pub upper_guard_va: Option<u64>,
    pub mapped_pages: usize,
}

/// Map `page_count` newly supplied physical frames starting at `base_va + PAGE_SIZE`,
/// deliberately leaving `base_va` (lower guard) and optionally `base_va + (page_count + 1) * PAGE_SIZE`
/// (upper guard) unmapped.
pub fn map_guarded_region<M, F>(
    mem: &mut M,
    pml4_frame: PhysFrame,
    base_va: u64,
    page_count: usize,
    perms: PagePermissions,
    upper_guard: bool,
    mut next_frame: F,
) -> Result<GuardedRegion, PagingError>
where
    M: PageTableMemory,
    F: FnMut(&mut M) -> Option<PhysFrame>,
{
    if base_va % PAGE_SIZE != 0 {
        return Err(PagingError::MisalignedAddress(base_va));
    }
    let lower_guard_va = base_va;
    let usable_start_va = base_va
        .checked_add(PAGE_SIZE)
        .ok_or(PagingError::NonCanonicalAddress(base_va))?;
    let total_bytes = (page_count as u64)
        .checked_mul(PAGE_SIZE)
        .ok_or(PagingError::NonCanonicalAddress(base_va))?;
    let usable_end_va = usable_start_va
        .checked_add(total_bytes)
        .ok_or(PagingError::NonCanonicalAddress(base_va))?;

    // Validate canonical addresses for guard pages as well.
    let _ = VirtIndices::from_virt(lower_guard_va)?;
    if upper_guard {
        let _ = VirtIndices::from_virt(usable_end_va)?;
    }

    for i in 0..page_count {
        let va = usable_start_va + (i as u64) * PAGE_SIZE;
        let frame = next_frame(mem).ok_or(PagingError::OutOfFrames)?;
        map_4k(mem, pml4_frame, va, frame, perms)?;
    }

    Ok(GuardedRegion {
        lower_guard_va,
        usable_start_va,
        usable_end_va,
        upper_guard_va: if upper_guard { Some(usable_end_va) } else { None },
        mapped_pages: page_count,
    })
}

/// Populate a freshly allocated per-process PML4 by sharing supervisor-only kernel entries
/// (`PML4[0]` identity/UEFI kernel image + `PML4[256..512]` higher-half kernel stacks/heap)
/// while keeping private user slots `PML4[1..256]` completely empty.
pub fn clone_kernel_pml4_entries(src_kernel_pml4: &PageTable, dst_user_pml4: &mut PageTable) {
    dst_user_pml4.zero();
    // Share supervisor-only PML4[0] (kernel PE image, physical RAM identity map, LAPIC/IOAPIC MMIO).
    dst_user_pml4.entries[0] = src_kernel_pml4.entries[0];
    // Share supervisor-only upper-half kernel PML4[256..512] (guarded stacks & heap).
    for idx in 256..ENTRIES_PER_TABLE {
        dst_user_pml4.entries[idx] = src_kernel_pml4.entries[idx];
    }
}

/// Frame reclamation summary returned by `reclaim_user_address_space`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ReclaimedCounts {
    /// Number of 4 KiB user leaf frames freed (code, rodata, data, stack).
    pub leaf_frames: usize,
    /// Number of 4 KiB private page-table frames freed (PT + PD + PDPT + user PML4).
    pub table_frames: usize,
}

impl ReclaimedCounts {
    #[inline]
    pub const fn total(self) -> usize {
        self.leaf_frames + self.table_frames
    }
}

/// Walk ONLY process-private user slots `PML4[1..256]` of `user_pml4` and invoke `free_frame`
/// on every mapped 4 KiB leaf user frame, every intermediate user `PT`/`PD`/`PDPT` frame, and
/// finally `user_pml4` itself.
///
/// Strictly skips shared kernel slots `PML4[0]` and `PML4[256..512]` and any non-user entry.
pub fn reclaim_user_address_space<M, F>(
    mem: &M,
    user_pml4: PhysFrame,
    mut free_frame: F,
) -> Result<ReclaimedCounts, PagingError>
where
    M: PageTableMemory,
    F: FnMut(PhysFrame),
{
    let mut counts = ReclaimedCounts::default();

    for pml4_idx in 1..256usize {
        let pml4_e = mem.table_ref(user_pml4).entries[pml4_idx];
        if !pml4_e.is_present() || !pml4_e.is_user() {
            continue;
        }
        if pml4_e.is_huge() {
            return Err(PagingError::UnexpectedHugePage((pml4_idx as u64) << 39));
        }
        let pdpt_frame = pml4_e.frame().ok_or(PagingError::NotMapped(0))?;

        for pdpt_idx in 0..ENTRIES_PER_TABLE {
            let pdpt_e = mem.table_ref(pdpt_frame).entries[pdpt_idx];
            if !pdpt_e.is_present() || !pdpt_e.is_user() {
                continue;
            }
            if pdpt_e.is_huge() {
                return Err(PagingError::UnexpectedHugePage(
                    ((pml4_idx as u64) << 39) | ((pdpt_idx as u64) << 30),
                ));
            }
            let pd_frame = pdpt_e.frame().ok_or(PagingError::NotMapped(0))?;

            for pd_idx in 0..ENTRIES_PER_TABLE {
                let pd_e = mem.table_ref(pd_frame).entries[pd_idx];
                if !pd_e.is_present() || !pd_e.is_user() {
                    continue;
                }
                if pd_e.is_huge() {
                    return Err(PagingError::UnexpectedHugePage(
                        ((pml4_idx as u64) << 39)
                            | ((pdpt_idx as u64) << 30)
                            | ((pd_idx as u64) << 21),
                    ));
                }
                let pt_frame = pd_e.frame().ok_or(PagingError::NotMapped(0))?;

                for pt_idx in 0..ENTRIES_PER_TABLE {
                    let pt_e = mem.table_ref(pt_frame).entries[pt_idx];
                    if !pt_e.is_present() || !pt_e.is_user() {
                        continue;
                    }
                    if let Some(leaf_frame) = pt_e.frame() {
                        free_frame(leaf_frame);
                        counts.leaf_frames += 1;
                    }
                }

                free_frame(pt_frame);
                counts.table_frames += 1;
            }

            free_frame(pd_frame);
            counts.table_frames += 1;
        }

        free_frame(pdpt_frame);
        counts.table_frames += 1;
    }

    free_frame(user_pml4);
    counts.table_frames += 1;
    Ok(counts)
}

fn ensure_next_table<M: PageTableMemory>(
    mem: &mut M,
    parent_frame: PhysFrame,
    entry_idx: usize,
    user: bool,
    va: u64,
) -> Result<PhysFrame, PagingError> {
    let existing = mem.table_ref(parent_frame).entries[entry_idx];
    if existing.is_present() {
        if existing.is_huge() {
            return Err(PagingError::UnexpectedHugePage(va));
        }
        if user && !existing.is_user() {
            return Err(PagingError::UserMappingInKernelTable(va));
        }
        return existing.frame().ok_or(PagingError::NotMapped(va));
    }

    let child_frame = mem.alloc_zeroed_table().ok_or(PagingError::OutOfFrames)?;
    let entry = PageTableEntry::new_table(child_frame, user)?;
    mem.table_mut(parent_frame).entries[entry_idx] = entry;
    Ok(child_frame)
}

/// Decoded x86_64 Page-Fault (`#PF`, vector 14) hardware error code
/// (Intel SDM Vol. 3A, Section 4.7, Figure 4-12).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PageFaultError {
    /// Bit 0 (`P`): `false` = non-present page, `true` = page-level protection violation.
    pub present: bool,
    /// Bit 1 (`W/R`): `false` = read access, `true` = write access.
    pub write: bool,
    /// Bit 2 (`U/S`): `false` = supervisor mode (CPL < 3), `true` = user mode (CPL == 3).
    pub user: bool,
    /// Bit 3 (`RSVD`): reserved bit violation in a paging-structure entry.
    pub reserved_bit: bool,
    /// Bit 4 (`I/D`): instruction fetch fault (when `IA32_EFER.NXE = 1` or SMEP).
    pub instruction_fetch: bool,
}

impl PageFaultError {
    #[inline]
    pub const fn decode(raw: u64) -> Self {
        Self {
            present: (raw & (1 << 0)) != 0,
            write: (raw & (1 << 1)) != 0,
            user: (raw & (1 << 2)) != 0,
            reserved_bit: (raw & (1 << 3)) != 0,
            instruction_fetch: (raw & (1 << 4)) != 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{align_of, size_of};

    struct MockPageMemory {
        tables: Vec<PageTable>,
        base_phys: u64,
    }

    impl MockPageMemory {
        fn new(base_phys: u64) -> Self {
            Self {
                tables: Vec::new(),
                base_phys,
            }
        }
    }

    impl PageTableMemory for MockPageMemory {
        fn alloc_zeroed_table(&mut self) -> Option<PhysFrame> {
            let idx = self.tables.len() as u64;
            self.tables.push(PageTable::new_empty());
            PhysFrame::from_start_address(self.base_phys + idx * PAGE_SIZE).ok()
        }

        fn table_ref(&self, frame: PhysFrame) -> &PageTable {
            let idx = ((frame.start_address() - self.base_phys) / PAGE_SIZE) as usize;
            &self.tables[idx]
        }

        fn table_mut(&mut self, frame: PhysFrame) -> &mut PageTable {
            let idx = ((frame.start_address() - self.base_phys) / PAGE_SIZE) as usize;
            &mut self.tables[idx]
        }
    }

    #[test]
    fn page_table_layout_and_flag_bits_match_intel_sdm_vol3a() {
        assert_eq!(size_of::<PageTable>(), 4096);
        assert_eq!(align_of::<PageTable>(), 4096);
        assert_eq!(size_of::<PageTableEntry>(), 8);

        assert_eq!(flags::PRESENT, 1 << 0);
        assert_eq!(flags::WRITABLE, 1 << 1);
        assert_eq!(flags::USER, 1 << 2);
        assert_eq!(flags::WRITE_THROUGH, 1 << 3);
        assert_eq!(flags::CACHE_DISABLE, 1 << 4);
        assert_eq!(flags::ACCESSED, 1 << 5);
        assert_eq!(flags::DIRTY, 1 << 6);
        assert_eq!(flags::HUGE_PAGE, 1 << 7);
        assert_eq!(flags::GLOBAL, 1 << 8);
        assert_eq!(flags::NO_EXECUTE, 1 << 63);
        assert_eq!(PHYS_ADDR_MASK, 0x000F_FFFF_FFFF_F000);
    }

    #[test]
    fn enforces_canonical_addresses_and_wx_policy() {
        assert!(is_canonical_4level(0x0000_0000_0000_1000));
        assert!(is_canonical_4level(0x0000_7FFF_FFFF_F000));
        assert!(!is_canonical_4level(0x0000_8000_0000_0000));
        assert!(!is_canonical_4level(0xFFFF_7FFF_FFFF_F000));
        assert!(is_canonical_4level(0xFFFF_8000_0000_0000));
        assert!(is_canonical_4level(0xFFFF_A000_0000_1000));

        // W^X must reject simultaneous writable + executable
        assert_eq!(
            PagePermissions::validated_leaf_flags(true, true, false),
            Err(PagingError::WxViolation)
        );
        // RX, RO+NX, RW+NX are allowed
        let rx = PagePermissions::validated_leaf_flags(false, true, false).unwrap();
        assert_eq!(rx, flags::PRESENT);
        let rwnx = PagePermissions::validated_leaf_flags(true, false, false).unwrap();
        assert_eq!(rwnx, flags::PRESENT | flags::WRITABLE | flags::NO_EXECUTE);

        // Verify all preset permissions satisfy W^X
        let f = PhysFrame::from_start_address(0x20_0000).unwrap();
        for p in [
            PagePermissions::KernelCode,
            PagePermissions::KernelRoData,
            PagePermissions::KernelData,
            PagePermissions::KernelMmio,
        ] {
            let e = PageTableEntry::new_leaf_4k(f, p).unwrap();
            assert!(!e.is_wx_violation());
            assert!(!e.is_user());
        }
    }

    #[test]
    fn four_level_map_translate_unmap_and_guarded_region_work() {
        let mut mem = MockPageMemory::new(0x10_0000);
        let pml4 = mem.alloc_zeroed_table().unwrap();

        let code_va = 0xFFFF_8000_0020_1000;
        let code_pa = PhysFrame::from_start_address(0x0020_1000).unwrap();
        map_4k(&mut mem, pml4, code_va, code_pa, PagePermissions::KernelCode).unwrap();

        // Double mapping same VA must fail with AlreadyMapped
        assert_eq!(
            map_4k(&mut mem, pml4, code_va, code_pa, PagePermissions::KernelData),
            Err(PagingError::AlreadyMapped(code_va))
        );

        let tr = translate_4k(&mem, pml4, code_va + 0x123).unwrap();
        assert_eq!(tr.phys_addr, 0x0020_1123);
        assert!(tr.leaf_entry.is_present());
        assert!(!tr.leaf_entry.is_writable());
        assert!(!tr.leaf_entry.is_no_execute());

        // Map a 4-page guarded heap region at 0xFFFF_A000_0000_0000
        let mut next_phys = 0x0040_0000u64;
        let region = map_guarded_region(
            &mut mem,
            pml4,
            0xFFFF_A000_0000_0000,
            4,
            PagePermissions::KernelData,
            true,
            |_| {
                let f = PhysFrame::from_start_address(next_phys).ok();
                next_phys += PAGE_SIZE;
                f
            },
        )
        .unwrap();

        assert_eq!(region.lower_guard_va, 0xFFFF_A000_0000_0000);
        assert_eq!(region.usable_start_va, 0xFFFF_A000_0000_1000);
        assert_eq!(region.usable_end_va, 0xFFFF_A000_0000_5000);
        assert_eq!(region.upper_guard_va, Some(0xFFFF_A000_0000_5000));

        // Guard pages must be unmapped
        assert_eq!(
            translate_4k(&mem, pml4, region.lower_guard_va),
            Err(PagingError::NotMapped(region.lower_guard_va))
        );
        assert_eq!(
            translate_4k(&mem, pml4, region.upper_guard_va.unwrap()),
            Err(PagingError::NotMapped(region.upper_guard_va.unwrap()))
        );

        // Usable pages must be mapped RW+NX
        let heap_tr = translate_4k(&mem, pml4, region.usable_start_va + 0x40).unwrap();
        assert_eq!(heap_tr.phys_addr, 0x0040_0040);
        assert!(heap_tr.leaf_entry.is_writable());
        assert!(heap_tr.leaf_entry.is_no_execute());

        // Unmap code page cleanly
        assert_eq!(unmap_4k(&mut mem, pml4, code_va), Ok(code_pa));
        assert_eq!(translate_4k(&mem, pml4, code_va), Err(PagingError::NotMapped(code_va)));
    }

    #[test]
    fn decodes_intel_sdm_page_fault_error_codes() {
        let non_present_read = PageFaultError::decode(0x0);
        assert!(!non_present_read.present);
        assert!(!non_present_read.write);
        assert!(!non_present_read.user);

        let ro_write_violation = PageFaultError::decode(0x3);
        assert!(ro_write_violation.present);
        assert!(ro_write_violation.write);
        assert!(!ro_write_violation.user);

        let nx_fetch_violation = PageFaultError::decode(0x11);
        assert!(nx_fetch_violation.present);
        assert!(nx_fetch_violation.instruction_fetch);
    }

    #[test]
    fn per_process_user_mappings_isolate_spaces_and_protect_kernel_tables() {
        let mut mem = MockPageMemory::new(0x0010_0000);
        let kernel_pml4 = mem.alloc_zeroed_table().unwrap();
        let kern_va = 0x0000_0000_0020_0000u64; // PML4[0]
        let heap_va = 0xFFFF_A000_0000_1000u64; // PML4[320]
        let f_kern = PhysFrame::from_start_address(0x0020_0000).unwrap();
        let f_heap = PhysFrame::from_start_address(0x0030_0000).unwrap();

        map_4k(&mut mem, kernel_pml4, kern_va, f_kern, PagePermissions::KernelCode).unwrap();
        map_4k(&mut mem, kernel_pml4, heap_va, f_heap, PagePermissions::KernelData).unwrap();

        let proc_pml4 = mem.alloc_zeroed_table().unwrap();
        let kernel_copy = mem.table_ref(kernel_pml4).clone();
        clone_kernel_pml4_entries(&kernel_copy, mem.table_mut(proc_pml4));

        // Kernel entries are shared supervisor-only (U/S = 0)
        assert!(!translate_4k(&mem, proc_pml4, kern_va).unwrap().leaf_entry.is_user());
        assert!(!translate_4k(&mem, proc_pml4, heap_va).unwrap().leaf_entry.is_user());

        // Mapping a user page inside supervisor-only PML4[0] must be rejected!
        let f_bad = PhysFrame::from_start_address(0x0050_0000).unwrap();
        assert_eq!(
            map_4k(&mut mem, proc_pml4, 0x0000_0000_0040_0000, f_bad, PagePermissions::UserCode),
            Err(PagingError::UserMappingInKernelTable(0x0000_0000_0040_0000))
        );

        // Mapping a user page inside private PML4[1] succeeds with U/S=1 across all levels.
        let user_code_va = 0x0000_0080_0040_0000u64;
        let user_data_va = 0x0000_0080_0040_1000u64;
        let f_ucode = PhysFrame::from_start_address(0x0060_0000).unwrap();
        let f_udata = PhysFrame::from_start_address(0x0060_1000).unwrap();

        map_4k(&mut mem, proc_pml4, user_code_va, f_ucode, PagePermissions::UserCode).unwrap();
        map_4k(&mut mem, proc_pml4, user_data_va, f_udata, PagePermissions::UserData).unwrap();

        let tr_code = translate_4k(&mem, proc_pml4, user_code_va).unwrap();
        assert!(tr_code.leaf_entry.is_user() && !tr_code.leaf_entry.is_writable() && !tr_code.leaf_entry.is_no_execute());

        let tr_data = translate_4k(&mem, proc_pml4, user_data_va).unwrap();
        assert!(tr_data.leaf_entry.is_user() && tr_data.leaf_entry.is_writable() && tr_data.leaf_entry.is_no_execute());

        // User mapping must NOT leak back into kernel_pml4.
        assert_eq!(translate_4k(&mem, kernel_pml4, user_code_va), Err(PagingError::NotMapped(user_code_va)));
    }

    #[test]
    fn reclaim_user_address_space_frees_only_user_frames_and_tables() {
        let mut mem = MockPageMemory::new(0x0010_0000);
        let kernel_pml4 = mem.alloc_zeroed_table().unwrap();
        let kern_va = 0x0000_0000_0020_0000u64;
        let heap_va = 0xFFFF_A000_0000_1000u64;
        let f_kern = PhysFrame::from_start_address(0x0020_0000).unwrap();
        let f_heap = PhysFrame::from_start_address(0x0030_0000).unwrap();

        map_4k(&mut mem, kernel_pml4, kern_va, f_kern, PagePermissions::KernelCode).unwrap();
        map_4k(&mut mem, kernel_pml4, heap_va, f_heap, PagePermissions::KernelData).unwrap();
        let kernel_table_count = mem.tables.len();

        let proc_pml4 = mem.alloc_zeroed_table().unwrap();
        let kernel_copy = mem.table_ref(kernel_pml4).clone();
        clone_kernel_pml4_entries(&kernel_copy, mem.table_mut(proc_pml4));

        // Map 2 user code/data frames (PML4[1]) + 2 user stack frames (PML4[127]).
        let f_u1 = PhysFrame::from_start_address(0x0060_0000).unwrap();
        let f_u2 = PhysFrame::from_start_address(0x0060_1000).unwrap();
        let f_s1 = PhysFrame::from_start_address(0x0060_2000).unwrap();
        let f_s2 = PhysFrame::from_start_address(0x0060_3000).unwrap();
        map_4k(&mut mem, proc_pml4, 0x0000_0080_0040_0000, f_u1, PagePermissions::UserCode).unwrap();
        map_4k(&mut mem, proc_pml4, 0x0000_0080_0040_1000, f_u2, PagePermissions::UserRoData).unwrap();
        map_4k(&mut mem, proc_pml4, 0x0000_7FFF_F000_1000, f_s1, PagePermissions::UserData).unwrap();
        map_4k(&mut mem, proc_pml4, 0x0000_7FFF_F000_2000, f_s2, PagePermissions::UserData).unwrap();

        let user_tables_allocated = mem.tables.len() - kernel_table_count;
        let mut freed = Vec::new();
        let counts = reclaim_user_address_space(&mem, proc_pml4, |f| freed.push(f)).unwrap();

        assert_eq!(counts.leaf_frames, 4);
        assert_eq!(counts.table_frames, user_tables_allocated);
        assert_eq!(freed.len(), counts.total());
        assert!(freed.contains(&f_u1));
        assert!(freed.contains(&f_u2));
        assert!(freed.contains(&f_s1));
        assert!(freed.contains(&f_s2));
        assert!(freed.contains(&proc_pml4));
        // Must NEVER free shared kernel leaf frames or kernel PML4!
        assert!(!freed.contains(&f_kern));
        assert!(!freed.contains(&f_heap));
        assert!(!freed.contains(&kernel_pml4));
    }
}
