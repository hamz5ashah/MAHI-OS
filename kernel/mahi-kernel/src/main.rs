//! Mahi OS Kernel — Stages 1 & 2: UEFI Boot, GDT/TSS/IDT, Frame Allocator, 4-Level W^X Paging,
//! Guard Pages, and Kernel Heap.
//!
//! Zero external crates; all pure logic resides in `mahi-arch` (`#![forbid(unsafe_code)]`)
//! and all privileged hardware access is isolated to `arch/`, `boot/`, and `mm/`.

#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod boot;
mod mm;

use core::panic::PanicInfo;

use mahi_arch::uefi_abi::{Handle, Status, SystemTable};

use crate::arch::{cpu, interrupts, qemu_exit, serial};
use crate::boot::uefi::{exit_uefi_boot_services, BootInfo};

/// UEFI PE32+ image entry point (`EFI_IMAGE_ENTRY_POINT`, UEFI 2.10 Section 4.1).
#[no_mangle]
pub extern "efiapi" fn efi_main(image_handle: Handle, system_table: *mut SystemTable) -> Status {
    // Initialize COM1 (0x3F8) first so even early UEFI handoff failures are visible on serial.
    let serial_ok = serial::init();
    if serial_ok {
        serial_println!("[mahi] Stage 1 boot starting (COM1 0x3F8 115200 8N1 ready)");
    }

    // SAFETY: `image_handle` and `system_table` are supplied by UEFI firmware per Section 4.1.
    let boot_info = match unsafe { exit_uefi_boot_services(image_handle, system_table) } {
        Ok(info) => info,
        Err(err) => {
            serial_println!("[mahi] ERROR: UEFI ExitBootServices handoff failed: {}", err);
            qemu_exit::exit_failure();
        }
    };

    kernel_main(boot_info);
}

/// Safe kernel entry after UEFI Boot Services have been exited and interrupts masked.
fn kernel_main(boot: BootInfo) -> ! {
    let mem = boot.memory_summary;
    serial_println!(
        "[mahi] UEFI exited cleanly (spec rev={:#x}, fw rev={:#x})",
        boot.uefi_revision,
        boot.firmware_revision
    );
    serial_println!(
        "[mahi] Memory map: {} descriptors ({} bytes, stride={}B, ver={})",
        mem.descriptor_count,
        boot.memory_map_bytes,
        boot.descriptor_size,
        boot.descriptor_version
    );
    serial_println!(
        "[mahi] RAM summary: conventional={} MiB, boot-reclaim={} MiB, total-usable={} MiB, highest={:#x}",
        mem.conventional_bytes / (1024 * 1024),
        mem.reclaimable_boot_bytes / (1024 * 1024),
        mem.total_usable_bytes / (1024 * 1024),
        mem.highest_usable_addr
    );

    // Switch away from OVMF's firmware GDT/IDT onto our own GDT + 64-bit TSS (IST1) + 256-entry IDT.
    interrupts::init_tables();
    serial_println!("[mahi] Loaded Mahi GDT (CS=0x08, DS=0x10, TSS=0x28/IST1) and 256-entry IDT");

    // Prove our own IDT is active and returns cleanly from exceptions (`#BP`, vector 3).
    if !interrupts::run_idt_selftest() {
        serial_println!("[mahi] ERROR: IDT #BP self-test did not execute handler");
        qemu_exit::exit_failure();
    }
    serial_println!("[mahi] IDT self-test passed (int3 -> handler -> iretq)");

    // Enable architectural CPU security mitigations supported by this CPU (WP, NXE, SMEP, SMAP).
    // SAFETY: Running in Ring 0 on supervisor-only identity page tables with interrupts disabled.
    let (features, hardening) = unsafe { cpu::apply_cpu_hardening() };
    serial_println!(
        "[mahi] CPU security: CPUID(NX={}, SMEP={}, SMAP={}) -> active(WP={}, NXE={}, SMEP={}, SMAP={})",
        features.nx,
        features.smep,
        features.smap,
        hardening.wp_enabled,
        hardening.nxe_enabled,
        hardening.smep_enabled,
        hardening.smap_enabled
    );

    // Stage 2: Physical frame allocator, 4-level W^X page tables, guard pages, and kernel heap.
    // SAFETY: Called once on BSP after GDT/IDT and CR0.WP/EFER.NXE are active with IF=0.
    if let Err(err) = unsafe { mm::init_stage2(&boot) } {
        serial_println!("[mahi] ERROR: Stage 2 memory init failed: {:?}", err);
        qemu_exit::exit_failure();
    }

    // Acceptance marker required by automated QEMU verification.
    serial_println!("Mahi kernel up");

    qemu_exit::exit_success()
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    cpu::disable_interrupts();
    serial_println!();
    serial_println!("[mahi] KERNEL PANIC: {}", info);
    qemu_exit::exit_failure()
}
