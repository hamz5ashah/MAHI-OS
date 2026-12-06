# Mahi Kernel — Stage 2 Design Note: Memory Management

## Scope & Acceptance Gate
Stage 2 replaces firmware-owned identity RWX page tables with Mahi's own memory subsystem:
1. **Physical 4 KiB frame allocator** initialized directly from the UEFI 2.10 memory map (`mahi-arch/src/frame.rs`).
2. **4-level x86_64 paging (`PML4 -> PDPT -> PD -> PT`)** with strict **W^X** enforcement and unmapped **guard pages** (`mahi-arch/src/paging.rs`, `mahi-arch/src/pe.rs`, `mahi-kernel/src/mm/mod.rs`).
3. **Kernel heap (`#[global_allocator]` + `alloc`)** backed by guarded RW+NX virtual pages (`mahi-arch/src/heap.rs`, `mahi-kernel/src/mm/heap.rs`).
4. **Automated verification:** host unit tests (`cargo test -p mahi-arch`) and live QEMU/OVMF serial pass/fail assertions (`make -C kernel check`), including live hardware `#PF` probes on an unmapped guard page and a read-only W^X page.

## Primary Specifications Cited
- **Intel 64 and IA-32 Architectures Software Developer's Manual, Vol. 3A:**
  - **§2.5 (Control Registers):** `CR0.WP` (bit 16, write-protect supervisor pages), `CR2` (page-fault linear address), `CR3` (4 KiB-aligned PML4 physical base).
  - **§4.5 (4-Level Paging and 5-Level Paging):**
    - **Figure 4-8:** 48-bit canonical linear address decomposition (`PML4[47:39]`, `PDPT[38:30]`, `PD[29:21]`, `PT[20:12]`, `Offset[11:0]`).
    - **Table 4-14 (PML4E), Table 4-15/4-16 (PDPTE), Table 4-17/4-18 (PDE), Table 4-19 (4-KByte PTE):** bit 0 `P`, bit 1 `R/W`, bit 2 `U/S`, bit 3 `PWT`, bit 4 `PCD`, bit 5 `A`, bit 6 `D`, bit 7 `PS`/`PAT`, bit 8 `G`, bits `51:12` physical address (`0x000F_FFFF_FFFF_F000`), bit 63 `XD` (Execute-Disable).
  - **§4.6 (Access Rights):** combining `R/W`, `U/S`, `CR0.WP`, and `IA32_EFER.NXE` (bit 11) + `XD` (bit 63) across paging levels.
  - **§4.7 (Page-Fault Exceptions, Figure 4-12):** `#PF` (vector 14) error code bit layout (`P=bit 0`, `W/R=bit 1`, `U/S=bit 2`, `RSVD=bit 3`, `I/D=bit 4`).
  - **§4.10.4 (`INVLPG`):** single-page TLB invalidation.
- **UEFI Specification Version 2.10:**
  - **§7.2 (`EFI_MEMORY_DESCRIPTOR`, Table 7-5 / Table 7-6):** reclaiming `EfiConventionalMemory` (7), `EfiBootServicesCode` (3), and `EfiBootServicesData` (4) after `ExitBootServices`.
  - **§7.3.7 (`EFI_HANDLE_PROTOCOL`) & §9.1 (`EFI_LOADED_IMAGE_PROTOCOL`, GUID `{5B1B31A1-9562-11D2-8E3F-00A0C969723B}`):** capturing exact loaded PE image physical `image_base` (`+0x40`) and `image_size` (`+0x48`) before `ExitBootServices`.
- **Microsoft PE/COFF Format Specification:**
  - `IMAGE_DOS_HEADER.e_lfanew` (`+0x3C`), `"PE\0\0"` signature, Optional Header PE32+ magic `0x020B`, `IMAGE_SECTION_HEADER` (`VirtualSize`, `VirtualAddress`, `Characteristics`: `IMAGE_SCN_MEM_EXECUTE`, `IMAGE_SCN_MEM_READ`, `IMAGE_SCN_MEM_WRITE`).

## Architecture & Security Decisions
- **`#![forbid(unsafe_code)]` core logic in `mahi-arch`:**
  - `BitmapFrameAllocator<4096>` (32 KiB static `.bss`, tracking up to 1 GiB / 262,144 frames) starts **fail-closed** (all bits `1`), clears only usable UEFI RAM `>= 0x10_0000` (excluding null page 0 and legacy low 1 MiB), and explicitly reserves the kernel PE image and a 128 KiB window around the active boot stack. Double-frees and misaligned/out-of-range frees return typed errors.
  - `paging.rs` enforces **W^X** at construction time (`PagePermissions::validated_leaf_flags` rejects `writable && executable` with `PagingError::WxViolation`), validates 48-bit canonical addresses, and implements 4-level `map_4k`, `map_or_update_4k`, `unmap_4k`, `translate_4k`, and `map_guarded_region` over the `PageTableMemory` trait so the full mapper is unit-tested on the host.
  - `pe.rs` parses the loaded kernel's own PE32+ section headers (`SectionAlignment = 0x1000` verified on `mahi-kernel.efi`) and maps PE headers + `.rdata`/`.reloc` as `RO+NX`, `.text` as `R+X` (`!W`), and `.data`/`.bss` as `R+W+NX`. Any `R+W+X` section fails hard (`PeError::WxSectionViolation`).
  - `heap.rs` implements an address-ordered coalescing free-list allocator (`FreeListHeap`) over byte offsets with power-of-two alignment handling and double-free rejection.
- **Guard pages & hardware `#PF` verification:**
  - Page `0x0` is intentionally unmapped (NULL dereference trap).
  - Higher-half guarded kernel stack (`0xFFFF_9000_0000_0000`: 4 KiB lower guard + 64 KiB RW+NX + 4 KiB upper guard) and higher-half guarded kernel heap (`0xFFFF_A000_0000_0000`: 4 KiB lower guard + 256 KiB RW+NX + 4 KiB upper guard) are mapped via `map_guarded_region`.
  - After loading Mahi's `CR3`, `mm::init_stage2` runs two live hardware MMU `#PF` probes (`interrupts::probe_expected_page_fault_read` on the heap lower guard page asserting `CR2 == guard_va, P=0, W=0`, and `probe_expected_page_fault_write` on the read-only PE header page asserting `CR2 == image_base, P=1, W=1` under `CR0.WP=1`), followed by live `Box`/`Vec`/`String`/`BTreeMap` allocation + full coalescing verification on `GLOBAL_HEAP`.

## Known Limitations (Deferred to Later Stages)
- Physical RAM tracking is currently capped at 1 GiB (`FRAME_BITMAP_WORDS = 4096`); Stage 3/4 can dynamically size the bitmap in high RAM if >1 GiB guests are needed.
- The kernel still executes on the identity-mapped UEFI boot stack after verifying the guarded higher-half stack; switching `RSP` onto the guarded stack and introducing per-CPU stacks happens in Stage 3 (Interrupts/APIC/Timer) & Stage 4 (Processes/Threads).
- `GLOBAL_HEAP` uses an `AtomicBool` spinlock safe for single-core `IF=0` bring-up; Stage 3 will wrap heap locking with IRQ-save/restore (`cli`/`sti` guard) once hardware IRQs are enabled.
