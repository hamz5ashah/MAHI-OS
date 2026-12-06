//! Stage 2 Memory Management: Physical Frame Allocator, 4-Level x86_64 Paging (W^X + Guard Pages),
//! and Guarded Kernel Heap (`alloc`).
//!
//! Primary references:
//! - Intel SDM Vol. 3A, Section 4.5 (4-Level Paging, Figure 4-8, Tables 4-14..4-19)
//! - Intel SDM Vol. 3A, Section 4.6 (Access Rights: R/W, U/S, CR0.WP, IA32_EFER.NXE / XD)
//! - Intel SDM Vol. 3A, Section 4.7 (Page-Fault Exceptions `#PF`, Figure 4-12)
//! - UEFI 2.10 Section 7.2 (`EFI_MEMORY_DESCRIPTOR`) and Section 9.1 (`EFI_LOADED_IMAGE_PROTOCOL`)

pub mod heap;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

use mahi_arch::elf::{parse_elf64_exec, ElfError};
use mahi_arch::frame::{BitmapFrameAllocator, FrameStats, PhysFrame, PAGE_SIZE};
use mahi_arch::paging::{
    clone_kernel_pml4_entries, map_4k, map_guarded_region, map_or_update_4k,
    reclaim_user_address_space, translate_4k, unmap_4k, GuardedRegion, PageFaultError,
    PagePermissions, PageTable, PageTableMemory, PagingError, ReclaimedCounts,
};
use mahi_arch::pe::{parse_pe32_plus_headers, PeError};
use mahi_arch::syscall::{USER_STACK_GUARDED_BASE, USER_STACK_PAGES};
use mahi_arch::uefi_abi::{MemoryMapIter, MemoryType};

use crate::arch::{cpu, interrupts};
use crate::boot::uefi::BootInfo;
use crate::serial_println;

/// 4096 * 64 = 262,144 physical 4 KiB frames = 1 GiB tracked RAM (32 KiB static `.bss`).
const FRAME_BITMAP_WORDS: usize = 4096;

/// Guarded virtual kernel stack base: 4 KiB lower guard + 64 KiB RW+NX stack + 4 KiB upper guard.
pub const KERNEL_STACK_GUARDED_BASE: u64 = 0xFFFF_9000_0000_0000;
pub const KERNEL_STACK_PAGES: usize = 16; // 64 KiB

/// Guarded virtual kernel heap base: 4 KiB lower guard + 256 KiB RW+NX heap + 4 KiB upper guard.
pub const KERNEL_HEAP_GUARDED_BASE: u64 = 0xFFFF_A000_0000_0000;
pub const KERNEL_HEAP_PAGES: usize = 64; // 256 KiB

/// Cap individual MMIO descriptor identity mappings to avoid exhausting frames on large PCI apertures.
const MAX_IDENTITY_DESCRIPTOR_BYTES: u64 = 16 * 1024 * 1024;
/// Upper physical address bound for Stage 2 identity mapping (matches 1 GiB frame tracker).
const MAX_IDENTITY_PHYS_ADDR: u64 = (FRAME_BITMAP_WORDS as u64) * 64 * PAGE_SIZE;

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Base virtual address for dynamically allocated guarded kernel worker thread stacks.
/// Each slot reserves 128 KiB (4 KiB lower guard + usable pages + 4 KiB upper guard + slack).
const THREAD_STACK_POOL_BASE: u64 = 0xFFFF_9000_0010_0000;
const THREAD_STACK_SLOT_STRIDE: u64 = 128 * 1024;

static ACTIVE_PML4_PHYS: AtomicU64 = AtomicU64::new(0);
static NEXT_THREAD_STACK_VA: AtomicU64 = AtomicU64::new(THREAD_STACK_POOL_BASE);
static FRAME_LOCK: AtomicBool = AtomicBool::new(false);

struct StackSlotPool {
    slots: [u64; 32],
    len: usize,
}

struct StackPoolCell(UnsafeCell<StackSlotPool>);

// SAFETY: Accessed strictly while holding `FRAME_LOCK` under `cpu::without_interrupts`.
unsafe impl Sync for StackPoolCell {}

static FREE_STACK_SLOTS: StackPoolCell = StackPoolCell(UnsafeCell::new(StackSlotPool {
    slots: [0; 32],
    len: 0,
}));

struct BootFrameCell(UnsafeCell<BitmapFrameAllocator<FRAME_BITMAP_WORDS>>);

// SAFETY: Access is serialized by `FRAME_LOCK` inside `cpu::without_interrupts`.
unsafe impl Sync for BootFrameCell {}

static FRAME_ALLOCATOR: BootFrameCell =
    BootFrameCell(UnsafeCell::new(BitmapFrameAllocator::new_empty()));

#[inline]
fn with_frame_allocator<R>(
    f: impl FnOnce(&mut BitmapFrameAllocator<FRAME_BITMAP_WORDS>) -> R,
) -> R {
    cpu::without_interrupts(|| {
        while FRAME_LOCK
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        // SAFETY: Exclusive mutable access serialized by `FRAME_LOCK` with local IRQs disabled.
        let out = f(unsafe { &mut *FRAME_ALLOCATOR.0.get() });
        FRAME_LOCK.store(false, Ordering::Release);
        out
    })
}

/// Identity-mapped physical memory adapter implementing `mahi_arch::paging::PageTableMemory`.
struct IdentityPageTableMemory<'a> {
    frames: &'a mut BitmapFrameAllocator<FRAME_BITMAP_WORDS>,
}

impl<'a> PageTableMemory for IdentityPageTableMemory<'a> {
    fn alloc_zeroed_table(&mut self) -> Option<PhysFrame> {
        let frame = self.frames.allocate_frame()?;
        // SAFETY: Physical frame is freshly allocated, exclusively owned, 4 KiB-aligned,
        // and currently identity-mapped (both under OVMF and under our Stage 2 identity map).
        unsafe {
            let ptr = frame.start_address() as *mut PageTable;
            ptr.write_bytes(0, 1);
        }
        Some(frame)
    }

    fn table_ref(&self, frame: PhysFrame) -> &PageTable {
        // SAFETY: Caller only passes physical frames allocated for page tables inside identity-mapped RAM.
        unsafe { &*(frame.start_address() as *const PageTable) }
    }

    fn table_mut(&mut self, frame: PhysFrame) -> &mut PageTable {
        // SAFETY: Exclusive `&mut self` guarantees unique mutable access to page-table frames.
        unsafe { &mut *(frame.start_address() as *mut PageTable) }
    }
}

#[allow(dead_code)]
#[derive(Copy, Clone, Debug)]
pub struct Stage2Summary {
    pub frame_stats: FrameStats,
    pub pml4_phys: u64,
    pub stack_region: GuardedRegion,
    pub heap_region: GuardedRegion,
    pub pe_sections_mapped: usize,
}

#[allow(dead_code)]
#[derive(Copy, Clone, Debug)]
pub enum MemoryInitError {
    FrameInitFailed,
    FrameSelftestFailed,
    PeHeaderParseFailed(PeError),
    PagingFailed(PagingError),
    Cr3VerificationFailed,
    WxWalkVerificationFailed,
    GuardFaultSelftestFailed,
    RoWriteFaultSelftestFailed,
    HeapInitFailed,
    HeapSelftestFailed,
}

/// Initialize Stage 2 memory management, switch to Mahi's 4-level W^X page tables,
/// verify guard pages & W^X via hardware `#PF` probes, and verify the global kernel heap.
///
/// # Safety
/// Must be called once on the BSP after Stage 1 GDT/IDT and CPU hardening (`CR0.WP`, `EFER.NXE`)
/// are enabled with interrupts masked (`IF = 0`).
pub unsafe fn init_stage2(boot: &BootInfo) -> Result<Stage2Summary, MemoryInitError> {
    // SAFETY: Single-core Stage 2 initialization path (IF=0).
    let frames = unsafe { &mut *FRAME_ALLOCATOR.0.get() };

    // Reserve kernel PE image and a 128 KiB window around the currently active UEFI boot stack.
    let cur_rsp = cpu::read_rsp();
    let stack_win_start = cur_rsp.saturating_sub(64 * 1024) & !(PAGE_SIZE - 1);
    let stack_win_end = cur_rsp.saturating_add(64 * 1024 + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
    let kernel_end = boot
        .kernel_image_base
        .saturating_add(boot.kernel_image_size);

    let reserved = [
        (boot.kernel_image_base, kernel_end),
        (stack_win_start, stack_win_end),
    ];

    let initial_stats = frames
        .init_from_uefi_memory_map(boot.memory_map, boot.descriptor_size, &reserved)
        .map_err(|_| MemoryInitError::FrameInitFailed)?;

    // Self-test 1: physical frame alloc -> free -> reuse + double-free rejection.
    let f1 = frames
        .allocate_frame()
        .ok_or(MemoryInitError::FrameSelftestFailed)?;
    let f2 = frames
        .allocate_frame()
        .ok_or(MemoryInitError::FrameSelftestFailed)?;
    if f1 == f2 {
        return Err(MemoryInitError::FrameSelftestFailed);
    }
    frames
        .deallocate_frame(f1)
        .map_err(|_| MemoryInitError::FrameSelftestFailed)?;
    if frames.deallocate_frame(f1).is_ok() {
        return Err(MemoryInitError::FrameSelftestFailed);
    }
    let f1_reused = frames
        .allocate_frame()
        .ok_or(MemoryInitError::FrameSelftestFailed)?;
    if f1_reused != f1 {
        return Err(MemoryInitError::FrameSelftestFailed);
    }
    frames
        .deallocate_frame(f1_reused)
        .map_err(|_| MemoryInitError::FrameSelftestFailed)?;
    frames
        .deallocate_frame(f2)
        .map_err(|_| MemoryInitError::FrameSelftestFailed)?;

    serial_println!(
        "[mahi] Stage 2 frame allocator: {} free frames ({} MiB usable, reserved kernel={:#x}..{:#x}), alloc/free/reuse verified",
        initial_stats.free_frames,
        (initial_stats.free_frames as u64 * PAGE_SIZE) / (1024 * 1024),
        boot.kernel_image_base,
        kernel_end
    );

    // Parse our own loaded PE32+ headers so every kernel section gets strict W^X permissions.
    let header_len = (boot.kernel_image_size as usize).min(4096);
    // SAFETY: `boot.kernel_image_base` is our loaded UEFI PE32+ image (`EFI_LOADED_IMAGE_PROTOCOL`).
    let pe_header_bytes =
        unsafe { core::slice::from_raw_parts(boot.kernel_image_base as *const u8, header_len) };
    let pe = parse_pe32_plus_headers(pe_header_bytes)
        .map_err(MemoryInitError::PeHeaderParseFailed)?;

    // Build fresh Mahi 4-level page table (PML4 -> PDPT -> PD -> PT).
    let mut pt_mem = IdentityPageTableMemory { frames };
    let pml4_frame = pt_mem
        .alloc_zeroed_table()
        .ok_or(MemoryInitError::PagingFailed(PagingError::OutOfFrames))?;

    // 1. Identity-map usable physical RAM and firmware/ACPI descriptors below MAX_IDENTITY_PHYS_ADDR
    //    as RW+NX (`KernelData`) or uncacheable RW+NX (`KernelMmio`), keeping page 0 UNMAPPED (null guard).
    let iter = MemoryMapIter::new(boot.memory_map, boot.descriptor_size)
        .map_err(|_| MemoryInitError::FrameInitFailed)?;
    for desc in iter {
        let Some(ty) = desc.memory_type() else {
            continue;
        };
        if matches!(ty, MemoryType::UnusableMemory | MemoryType::UnacceptedMemoryType) {
            continue;
        }
        let Some(byte_len) = desc.byte_len() else {
            continue;
        };
        if desc.physical_start >= MAX_IDENTITY_PHYS_ADDR {
            continue;
        }
        let perms = if matches!(ty, MemoryType::MemoryMappedIo) {
            if byte_len > MAX_IDENTITY_DESCRIPTOR_BYTES {
                continue;
            }
            PagePermissions::KernelMmio
        } else {
            PagePermissions::KernelData
        };

        let start = desc.physical_start.max(PAGE_SIZE) & !(PAGE_SIZE - 1);
        let end = desc
            .physical_start
            .saturating_add(byte_len)
            .min(MAX_IDENTITY_PHYS_ADDR)
            & !(PAGE_SIZE - 1);
        let mut addr = start;
        while addr < end {
            let frame = PhysFrame::from_start_address(addr)
                .map_err(|_| MemoryInitError::PagingFailed(PagingError::MisalignedAddress(addr)))?;
            map_or_update_4k(&mut pt_mem, pml4_frame, addr, frame, perms)
                .map_err(MemoryInitError::PagingFailed)?;
            addr += PAGE_SIZE;
        }
    }

    // Ensure the active boot stack window is explicitly mapped RW+NX.
    let mut sp_addr = stack_win_start.max(PAGE_SIZE);
    while sp_addr < stack_win_end {
        let frame = PhysFrame::from_start_address(sp_addr)
            .map_err(|_| MemoryInitError::PagingFailed(PagingError::MisalignedAddress(sp_addr)))?;
        map_or_update_4k(&mut pt_mem, pml4_frame, sp_addr, frame, PagePermissions::KernelData)
            .map_err(MemoryInitError::PagingFailed)?;
        sp_addr += PAGE_SIZE;
    }

    // 2. Overlay kernel PE32+ image pages with strict W^X permissions:
    //    - PE header page(s) -> KernelRoData (RO+NX)
    //    - .text             -> KernelCode   (RX, !W)
    //    - .rdata / .reloc   -> KernelRoData (RO+NX)
    //    - .data / .bss      -> KernelData   (RW+NX)
    let hdr_pages = ((pe.size_of_headers as u64).max(1) + PAGE_SIZE - 1) / PAGE_SIZE;
    for p in 0..hdr_pages {
        let addr = boot.kernel_image_base + p * PAGE_SIZE;
        let frame = PhysFrame::from_start_address(addr)
            .map_err(|_| MemoryInitError::PagingFailed(PagingError::MisalignedAddress(addr)))?;
        map_or_update_4k(&mut pt_mem, pml4_frame, addr, frame, PagePermissions::KernelRoData)
            .map_err(MemoryInitError::PagingFailed)?;
    }

    let mut text_sample_va = 0u64;
    let mut rdata_sample_va = boot.kernel_image_base;
    let mut data_sample_va = 0u64;

    for sec in pe.sections() {
        let sec_start = boot.kernel_image_base + sec.virtual_address as u64;
        let sec_len = (sec.virtual_size as u64).max(1);
        let sec_end = (sec_start + sec_len + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        match sec.permissions {
            PagePermissions::KernelCode if text_sample_va == 0 => text_sample_va = sec_start,
            PagePermissions::KernelRoData => rdata_sample_va = sec_start,
            PagePermissions::KernelData if data_sample_va == 0 => data_sample_va = sec_start,
            _ => {}
        }
        let mut addr = sec_start & !(PAGE_SIZE - 1);
        while addr < sec_end {
            let frame = PhysFrame::from_start_address(addr)
                .map_err(|_| MemoryInitError::PagingFailed(PagingError::MisalignedAddress(addr)))?;
            map_or_update_4k(&mut pt_mem, pml4_frame, addr, frame, sec.permissions)
                .map_err(MemoryInitError::PagingFailed)?;
            addr += PAGE_SIZE;
        }
    }

    // 3. Map guarded higher-half kernel stack (64 KiB RW+NX + lower & upper 4 KiB guard pages).
    let stack_region = map_guarded_region(
        &mut pt_mem,
        pml4_frame,
        KERNEL_STACK_GUARDED_BASE,
        KERNEL_STACK_PAGES,
        PagePermissions::KernelData,
        true,
        |m| m.frames.allocate_frame(),
    )
    .map_err(MemoryInitError::PagingFailed)?;

    // 4. Map guarded higher-half kernel heap (256 KiB RW+NX + lower & upper 4 KiB guard pages).
    let heap_region = map_guarded_region(
        &mut pt_mem,
        pml4_frame,
        KERNEL_HEAP_GUARDED_BASE,
        KERNEL_HEAP_PAGES,
        PagePermissions::KernelData,
        true,
        |m| m.frames.allocate_frame(),
    )
    .map_err(MemoryInitError::PagingFailed)?;

    // Verify software page-table walk invariants BEFORE activating CR3.
    if translate_4k(&pt_mem, pml4_frame, 0x0).is_ok()
        || translate_4k(&pt_mem, pml4_frame, stack_region.lower_guard_va).is_ok()
        || translate_4k(&pt_mem, pml4_frame, heap_region.lower_guard_va).is_ok()
        || translate_4k(&pt_mem, pml4_frame, heap_region.upper_guard_va.unwrap()).is_ok()
    {
        return Err(MemoryInitError::WxWalkVerificationFailed);
    }

    let text_tr = translate_4k(&pt_mem, pml4_frame, text_sample_va)
        .map_err(|_| MemoryInitError::WxWalkVerificationFailed)?;
    let rdata_tr = translate_4k(&pt_mem, pml4_frame, rdata_sample_va)
        .map_err(|_| MemoryInitError::WxWalkVerificationFailed)?;
    let data_tr = translate_4k(&pt_mem, pml4_frame, data_sample_va)
        .map_err(|_| MemoryInitError::WxWalkVerificationFailed)?;

    if text_tr.leaf_entry.is_writable()
        || text_tr.leaf_entry.is_no_execute()
        || rdata_tr.leaf_entry.is_writable()
        || !rdata_tr.leaf_entry.is_no_execute()
        || !data_tr.leaf_entry.is_writable()
        || !data_tr.leaf_entry.is_no_execute()
    {
        return Err(MemoryInitError::WxWalkVerificationFailed);
    }

    // Activate our Mahi 4-level page tables!
    // SAFETY: `pml4_frame` maps our executing `.text` (RX), `.rdata` (RO+NX), `.data` (RW+NX),
    // active stack (RW+NX), GDT, TSS, and IDT with supervisor-only permissions.
    unsafe {
        cpu::write_cr3(pml4_frame.start_address());
    }
    if (cpu::read_cr3() & !0xFFF) != pml4_frame.start_address() {
        return Err(MemoryInitError::Cr3VerificationFailed);
    }
    ACTIVE_PML4_PHYS.store(pml4_frame.start_address(), Ordering::Release);

    serial_println!(
        "[mahi] Stage 2 paging: loaded Mahi CR3={:#x} (4-level, {} PE sections W^X: .text=RX, .rdata=RO+NX, .data=RW+NX, null+stack+heap guards unmapped)",
        pml4_frame.start_address(),
        pe.section_count
    );

    // Self-test 2: Hardware MMU `#PF` verification on an unmapped guard page AND a read-only W^X page.
    // SAFETY: `heap_region.lower_guard_va` is intentionally unmapped; IDT vector 14 recovers cleanly.
    let guard_fault = unsafe { interrupts::probe_expected_page_fault_read(heap_region.lower_guard_va) }
        .ok_or(MemoryInitError::GuardFaultSelftestFailed)?;
    let guard_pf = PageFaultError::decode(guard_fault.1);
    if guard_fault.0 != heap_region.lower_guard_va || guard_pf.present || guard_pf.write {
        return Err(MemoryInitError::GuardFaultSelftestFailed);
    }

    // SAFETY: `boot.kernel_image_base` is mapped `KernelRoData` (`!RW`) and `CR0.WP = 1`.
    let ro_fault = unsafe { interrupts::probe_expected_page_fault_write(boot.kernel_image_base) }
        .ok_or(MemoryInitError::RoWriteFaultSelftestFailed)?;
    let ro_pf = PageFaultError::decode(ro_fault.1);
    if ro_fault.0 != boot.kernel_image_base || !ro_pf.present || !ro_pf.write {
        return Err(MemoryInitError::RoWriteFaultSelftestFailed);
    }

    serial_println!(
        "[mahi] Stage 2 guard/W^X hardware #PF selftest passed (guard CR2={:#x} P=0, RO write CR2={:#x} P=1/W=1)",
        guard_fault.0,
        ro_fault.0
    );

    // Self-test 3: Initialize global Rust `alloc` heap on the guarded RW+NX region and exercise it.
    let heap_size = (heap_region.usable_end_va - heap_region.usable_start_va) as usize;
    // SAFETY: `[usable_start_va, usable_end_va)` is freshly mapped RW+NX between unmapped guard pages.
    unsafe {
        heap::GLOBAL_HEAP
            .init(heap_region.usable_start_va as usize, heap_size)
            .map_err(|_| MemoryInitError::HeapInitFailed)?;
    }

    run_heap_selftest(heap_size)?;

    let heap_st = heap::GLOBAL_HEAP.stats();
    serial_println!(
        "[mahi] Stage 2 kernel heap verified ({} KiB guarded at {:#x}, Box/Vec/String/BTreeMap + coalesce OK, free_blocks={})",
        heap_st.total_bytes / 1024,
        heap_region.usable_start_va,
        heap_st.free_block_count
    );

    Ok(Stage2Summary {
        frame_stats: pt_mem.frames.stats(),
        pml4_phys: pml4_frame.start_address(),
        stack_region,
        heap_region,
        pe_sections_mapped: pe.section_count,
    })
}

fn run_heap_selftest(expected_total: usize) -> Result<(), MemoryInitError> {
    {
        let boxed = Box::new(0x4D41_4849_5F4F_5332u64);
        if *boxed != 0x4D41_4849_5F4F_5332u64 {
            return Err(MemoryInitError::HeapSelftestFailed);
        }

        let mut vec = Vec::new();
        for i in 0u64..128 {
            vec.push(i.wrapping_mul(31).wrapping_add(7));
        }
        if vec.len() != 128 || vec[127] != 127 * 31 + 7 {
            return Err(MemoryInitError::HeapSelftestFailed);
        }

        let mut msg = String::from("Mahi");
        msg.push_str("-Stage2-Heap");
        if msg != "Mahi-Stage2-Heap" {
            return Err(MemoryInitError::HeapSelftestFailed);
        }

        let mut map = BTreeMap::new();
        map.insert("paging", 4u32);
        map.insert("wx", 1u32);
        map.insert("guards", 2u32);
        if map.get("paging") != Some(&4) || map.len() != 3 {
            return Err(MemoryInitError::HeapSelftestFailed);
        }
    }

    // After all allocations drop, coalescing must restore 100% free space in a single block.
    let st = heap::GLOBAL_HEAP.stats();
    if st.free_bytes != expected_total || st.used_bytes != 0 || st.free_block_count != 1 {
        return Err(MemoryInitError::HeapSelftestFailed);
    }
    Ok(())
}

/// Identity-map a single 4 KiB physical MMIO page with strong uncacheable (`KernelMmio`: RW+NX+PCD+PWT)
/// permissions in Mahi's active 4-level page tables (required for LAPIC/IOAPIC per Intel SDM §10.4.1).
pub fn map_identity_mmio_page(phys_addr: u64) -> Result<(), PagingError> {
    let page_phys = phys_addr & !(PAGE_SIZE - 1);
    let pml4_phys = ACTIVE_PML4_PHYS.load(Ordering::Acquire);
    if pml4_phys == 0 {
        return Err(PagingError::NotMapped(page_phys));
    }
    let pml4 = PhysFrame::from_start_address(pml4_phys)
        .map_err(|_| PagingError::MisalignedAddress(pml4_phys))?;
    let target_frame = PhysFrame::from_start_address(page_phys)
        .map_err(|_| PagingError::MisalignedAddress(page_phys))?;

    with_frame_allocator(|frames| {
        let mut pt_mem = IdentityPageTableMemory { frames };
        map_or_update_4k(
            &mut pt_mem,
            pml4,
            page_phys,
            target_frame,
            PagePermissions::KernelMmio,
        )?;
        cpu::invlpg(page_phys);
        Ok(())
    })
}

/// Ensure a physical byte range `[phys_addr, phys_addr + len)` (e.g. ACPI tables) is identity-mapped
/// read-only+NX if not already present in Mahi's active page tables.
pub fn ensure_identity_ro_mapped(phys_addr: u64, len: usize) -> Result<(), PagingError> {
    if len == 0 {
        return Ok(());
    }
    let pml4_phys = ACTIVE_PML4_PHYS.load(Ordering::Acquire);
    if pml4_phys == 0 {
        return Err(PagingError::NotMapped(phys_addr));
    }
    let pml4 = PhysFrame::from_start_address(pml4_phys)
        .map_err(|_| PagingError::MisalignedAddress(pml4_phys))?;
    let start = phys_addr & !(PAGE_SIZE - 1);
    let end = (phys_addr.saturating_add(len as u64) + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);

    with_frame_allocator(|frames| {
        let mut pt_mem = IdentityPageTableMemory { frames };
        let mut addr = start;
        while addr < end {
            if translate_4k(&pt_mem, pml4, addr).is_err() {
                let frame = PhysFrame::from_start_address(addr)
                    .map_err(|_| PagingError::MisalignedAddress(addr))?;
                map_or_update_4k(
                    &mut pt_mem,
                    pml4,
                    addr,
                    frame,
                    PagePermissions::KernelRoData,
                )?;
                cpu::invlpg(addr);
            }
            addr += PAGE_SIZE;
        }
        Ok(())
    })
}

/// Allocate and map a new guarded kernel thread stack (`usable_pages` RW+NX pages flanked by
/// unmapped lower and upper 4 KiB guard pages). Reuses freed virtual-address slots when available
/// so repeated process spawn/reap cycles do not allocate additional kernel page-table frames.
pub fn alloc_guarded_thread_stack(usable_pages: usize) -> Result<GuardedRegion, PagingError> {
    if usable_pages == 0 || usable_pages > 28 {
        return Err(PagingError::MisalignedAddress(usable_pages as u64));
    }
    let pml4_phys = ACTIVE_PML4_PHYS.load(Ordering::Acquire);
    if pml4_phys == 0 {
        return Err(PagingError::NotMapped(0));
    }
    let pml4 = PhysFrame::from_start_address(pml4_phys)
        .map_err(|_| PagingError::MisalignedAddress(pml4_phys))?;

    with_frame_allocator(|frames| {
        // SAFETY: `FRAME_LOCK` is held exclusively with local IRQs disabled.
        let pool = unsafe { &mut *FREE_STACK_SLOTS.0.get() };
        let base_va = if pool.len > 0 {
            pool.len -= 1;
            pool.slots[pool.len]
        } else {
            NEXT_THREAD_STACK_VA.fetch_add(THREAD_STACK_SLOT_STRIDE, Ordering::AcqRel)
        };

        let mut pt_mem = IdentityPageTableMemory { frames };
        let region = map_guarded_region(
            &mut pt_mem,
            pml4,
            base_va,
            usable_pages,
            PagePermissions::KernelData,
            true,
            |m| m.frames.allocate_frame(),
        )?;
        let mut va = region.usable_start_va;
        while va < region.usable_end_va {
            cpu::invlpg(va);
            va += PAGE_SIZE;
        }
        Ok(region)
    })
}

/// Unmap a guarded kernel thread stack, reclaim all of its backing physical frames, and return
/// its virtual-address slot to `FREE_STACK_SLOTS` for reuse.
///
/// Caller MUST ensure no CPU or thread is currently executing on `region`.
pub fn free_guarded_thread_stack(region: GuardedRegion) -> Result<usize, PagingError> {
    let pml4_phys = ACTIVE_PML4_PHYS.load(Ordering::Acquire);
    if pml4_phys == 0 {
        return Err(PagingError::NotMapped(0));
    }
    let pml4 = PhysFrame::from_start_address(pml4_phys)
        .map_err(|_| PagingError::MisalignedAddress(pml4_phys))?;

    with_frame_allocator(|frames| {
        let mut freed = 0usize;
        let mut va = region.usable_start_va;
        while va < region.usable_end_va {
            let unmapped_frame = {
                let mut pt_mem = IdentityPageTableMemory { frames };
                unmap_4k(&mut pt_mem, pml4, va)?
            };
            cpu::invlpg(va);
            let _ = frames.deallocate_frame(unmapped_frame);
            freed += 1;
            va += PAGE_SIZE;
        }

        // SAFETY: `FRAME_LOCK` is held exclusively with local IRQs disabled.
        let pool = unsafe { &mut *FREE_STACK_SLOTS.0.get() };
        if pool.len < pool.slots.len() {
            pool.slots[pool.len] = region.lower_guard_va;
            pool.len += 1;
        }
        Ok(freed)
    })
}

/// Reclaim every private user leaf frame and user page-table frame (`PML4[1..256]` + `user_pml4`)
/// belonging to an inactive per-process address space. Never touches shared kernel subtrees.
pub fn destroy_user_address_space(pml4_phys: u64) -> Result<ReclaimedCounts, PagingError> {
    let kernel_cr3 = kernel_pml4_phys();
    let active_cr3 = cpu::read_cr3() & !0xFFF;
    if pml4_phys == 0 || pml4_phys == kernel_cr3 || pml4_phys == active_cr3 {
        return Err(PagingError::MisalignedAddress(pml4_phys));
    }
    let user_pml4 = PhysFrame::from_start_address(pml4_phys)
        .map_err(|_| PagingError::MisalignedAddress(pml4_phys))?;

    with_frame_allocator(|frames| {
        let mut to_free = Vec::new();
        let counts = {
            let pt_mem = IdentityPageTableMemory { frames };
            reclaim_user_address_space(&pt_mem, user_pml4, |frame| to_free.push(frame))?
        };
        for frame in to_free {
            let _ = frames.deallocate_frame(frame);
        }
        Ok(counts)
    })
}

/// Current number of free 4 KiB physical frames tracked by `FRAME_ALLOCATOR`.
pub fn free_frame_count() -> usize {
    with_frame_allocator(|frames| frames.stats().free_frames)
}

/// Allocate a single zeroed, 4 KiB-aligned, identity-mapped physical RAM frame for DMA (VirtIO).
pub fn alloc_zeroed_dma_frame() -> Option<PhysFrame> {
    with_frame_allocator(|frames| {
        let frame = frames.allocate_frame()?;
        // SAFETY: Freshly allocated physical frame is exclusively owned and identity-mapped RW+NX.
        unsafe {
            core::ptr::write_bytes(frame.start_address() as *mut u8, 0, PAGE_SIZE as usize);
        }
        Some(frame)
    })
}

/// Return a DMA physical frame to `FRAME_ALLOCATOR` (caller must have halted device DMA first).
pub fn free_dma_frame(frame: PhysFrame) -> Result<(), &'static str> {
    with_frame_allocator(|frames| {
        frames
            .deallocate_frame(frame)
            .map_err(|_| "failed to free DMA frame")
    })
}

/// Return the physical base address of the kernel's root `PML4` table (`CR3`).
#[inline]
pub fn kernel_pml4_phys() -> u64 {
    ACTIVE_PML4_PHYS.load(Ordering::Acquire)
}

#[derive(Copy, Clone, Debug)]
pub enum UserLoadError {
    #[allow(dead_code)]
    Elf(ElfError),
    #[allow(dead_code)]
    Paging(PagingError),
    OutOfFrames,
}

#[derive(Copy, Clone, Debug)]
pub struct LoadedUserImage {
    pub pml4_phys: u64,
    pub entry_point: u64,
    pub user_stack_top: u64,
    #[allow(dead_code)]
    pub segment_count: usize,
}

/// Create a fresh per-process 4-level page table (`CR3`) sharing only supervisor-only kernel
/// mappings (`PML4[0]` + `PML4[256..512]`), validate and load a static ELF64 `ET_EXEC` binary
/// into private user pages (`U/S = 1`, strict W^X, NX on data/rodata), and map a guarded user stack.
pub fn load_user_elf64_image(elf_bytes: &[u8]) -> Result<LoadedUserImage, UserLoadError> {
    let parsed = parse_elf64_exec(elf_bytes).map_err(UserLoadError::Elf)?;
    let kernel_pml4_addr = kernel_pml4_phys();
    if kernel_pml4_addr == 0 {
        return Err(UserLoadError::Paging(PagingError::NotMapped(0)));
    }
    let kernel_pml4 = PhysFrame::from_start_address(kernel_pml4_addr)
        .map_err(|_| UserLoadError::Paging(PagingError::MisalignedAddress(kernel_pml4_addr)))?;

    with_frame_allocator(|frames| {
        let mut pt_mem = IdentityPageTableMemory { frames };
        let user_pml4 = pt_mem
            .alloc_zeroed_table()
            .ok_or(UserLoadError::OutOfFrames)?;

        // Copy supervisor-only kernel PML4 entries (`PML4[0]` and `PML4[256..512]`);
        // private user slots `PML4[1..256]` remain empty for this process only.
        {
            // SAFETY: `kernel_pml4` and `user_pml4` are distinct 4 KiB-aligned identity-mapped tables.
            let src_ref = unsafe { &*(kernel_pml4.start_address() as *const PageTable) };
            let dst_mut = unsafe { &mut *(user_pml4.start_address() as *mut PageTable) };
            clone_kernel_pml4_entries(src_ref, dst_mut);
        }

        // Load every validated `PT_LOAD` segment into freshly zeroed physical frames, copy file
        // bytes through the kernel's identity mapping, then map with strict user W^X permissions.
        for seg in parsed.segments() {
            let mut page_va = seg.page_start;
            while page_va < seg.page_end {
                let frame = pt_mem
                    .frames
                    .allocate_frame()
                    .ok_or(UserLoadError::OutOfFrames)?;

                // SAFETY: `frame` is freshly allocated, exclusively owned, 4 KiB-aligned, and
                // identity-mapped RW+NX in kernel PML4[0]. Zero full page first (handles `.bss`
                // and prevents kernel memory leaks to Ring 3!).
                unsafe {
                    core::ptr::write_bytes(frame.start_address() as *mut u8, 0, PAGE_SIZE as usize);
                }

                // Compute byte overlap between this 4 KiB page and the initialized file payload.
                let seg_file_start = seg.vaddr;
                let seg_file_end = seg.vaddr + seg.file_size as u64;
                let page_end_va = page_va + PAGE_SIZE;

                let copy_start = page_va.max(seg_file_start);
                let copy_end = page_end_va.min(seg_file_end);
                if copy_start < copy_end {
                    let dst_off = (copy_start - page_va) as usize;
                    let src_off = seg.file_offset + (copy_start - seg_file_start) as usize;
                    let count = (copy_end - copy_start) as usize;
                    let src_slice = &elf_bytes[src_off..src_off + count];
                    // SAFETY: `dst_off + count <= PAGE_SIZE` inside freshly owned `frame`.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            src_slice.as_ptr(),
                            (frame.start_address() as *mut u8).add(dst_off),
                            count,
                        );
                    }
                }

                map_4k(&mut pt_mem, user_pml4, page_va, frame, seg.permissions)
                    .map_err(UserLoadError::Paging)?;
                page_va += PAGE_SIZE;
            }
        }

        // Map a guarded 16 KiB user stack (`UserData`: RW+NX+U/S) flanked by unmapped guard pages.
        let user_stack = map_guarded_region(
            &mut pt_mem,
            user_pml4,
            USER_STACK_GUARDED_BASE,
            USER_STACK_PAGES,
            PagePermissions::UserData,
            true,
            |m| {
                let frame = m.frames.allocate_frame()?;
                // SAFETY: Zero newly allocated user stack page so no stale kernel data leaks to Ring 3.
                unsafe {
                    core::ptr::write_bytes(frame.start_address() as *mut u8, 0, PAGE_SIZE as usize);
                }
                Some(frame)
            },
        )
        .map_err(UserLoadError::Paging)?;

        Ok(LoadedUserImage {
            pml4_phys: user_pml4.start_address(),
            entry_point: parsed.entry_point,
            user_stack_top: user_stack.usable_end_va & !0xFu64,
            segment_count: parsed.segment_count,
        })
    })
}
