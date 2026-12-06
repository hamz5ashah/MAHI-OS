//! Audited UEFI 2.10 boot handoff: table validation, memory map capture, and `ExitBootServices`.
//!
//! Primary references:
//! - UEFI 2.10 Section 4.3 (`EFI_SYSTEM_TABLE`), Section 4.4 (`EFI_BOOT_SERVICES`)
//! - UEFI 2.10 Section 7.2 (`GetMemoryMap`), Section 7.4 (`ExitBootServices`),
//!   Section 7.5 (`SetWatchdogTimer`).

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};

use mahi_arch::uefi_abi::{
    find_acpi_rsdp, summarize_memory_map, ConfigurationTable, Handle, LoadedImageProtocol,
    MemoryMapError, MemoryMapSummary, Status, SystemTable, EFI_BOOT_SERVICES_SIGNATURE,
    EFI_LOADED_IMAGE_PROTOCOL_GUID, EFI_MEMORY_DESCRIPTOR_VERSION, EFI_SYSTEM_TABLE_SIGNATURE,
};

use crate::arch::cpu;

/// Static 64 KiB 16-byte-aligned buffer holding the final UEFI memory map snapshot.
/// Using a static buffer avoids calling `AllocatePool` between `GetMemoryMap` and
/// `ExitBootServices`, which would invalidate `map_key`.
const MEMORY_MAP_BUF_SIZE: usize = 64 * 1024;

#[repr(C, align(16))]
struct MemoryMapBuffer(UnsafeCell<[u8; MEMORY_MAP_BUF_SIZE]>);

// SAFETY: Written once during single-threaded UEFI boot before `ExitBootServices`,
// enforced dynamically by `UEFI_EXITED`.
unsafe impl Sync for MemoryMapBuffer {}

static MEMORY_MAP_BUF: MemoryMapBuffer = MemoryMapBuffer(UnsafeCell::new([0; MEMORY_MAP_BUF_SIZE]));
static UEFI_EXITED: AtomicBool = AtomicBool::new(false);

/// Verified boot handoff information passed to safe `kernel_main` after `ExitBootServices`.
#[derive(Copy, Clone, Debug)]
pub struct BootInfo {
    pub uefi_revision: u32,
    pub firmware_revision: u32,
    pub kernel_image_base: u64,
    pub kernel_image_size: u64,
    pub acpi_rsdp_addr: Option<u64>,
    pub descriptor_size: usize,
    pub descriptor_version: u32,
    pub memory_map_bytes: usize,
    pub memory_map: &'static [u8],
    pub memory_summary: MemoryMapSummary,
}

#[derive(Copy, Clone, Debug)]
pub enum UefiBootError {
    AlreadyExited,
    NullSystemTable,
    BadSystemTableSignature(u64),
    NullBootServices,
    BadBootServicesSignature(u64),
    LoadedImageProtocolFailed(Status),
    MemoryMapBufferTooSmall(usize),
    GetMemoryMapFailed(Status),
    UnsupportedDescriptorVersion(u32),
    ExitBootServicesFailed(Status),
    InvalidMemoryMap(MemoryMapError),
}

impl core::fmt::Display for UefiBootError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match *self {
            Self::AlreadyExited => write!(f, "exit_uefi_boot_services called more than once"),
            Self::NullSystemTable => write!(f, "null EFI_SYSTEM_TABLE pointer"),
            Self::BadSystemTableSignature(sig) => {
                write!(f, "invalid EFI_SYSTEM_TABLE signature {sig:#018x}")
            }
            Self::NullBootServices => write!(f, "null EFI_BOOT_SERVICES pointer"),
            Self::BadBootServicesSignature(sig) => {
                write!(f, "invalid EFI_BOOT_SERVICES signature {sig:#018x}")
            }
            Self::LoadedImageProtocolFailed(st) => {
                write!(f, "HandleProtocol(LOADED_IMAGE) failed with status {:#x}", st.0)
            }
            Self::MemoryMapBufferTooSmall(req) => {
                write!(f, "memory map buffer too small (firmware requires {req} bytes)")
            }
            Self::GetMemoryMapFailed(st) => write!(f, "GetMemoryMap failed with status {:#x}", st.0),
            Self::UnsupportedDescriptorVersion(v) => {
                write!(f, "unsupported EFI_MEMORY_DESCRIPTOR version {v}")
            }
            Self::ExitBootServicesFailed(st) => {
                write!(f, "ExitBootServices failed with status {:#x}", st.0)
            }
            Self::InvalidMemoryMap(err) => write!(f, "invalid UEFI memory map ({err:?})"),
        }
    }
}

/// Validate UEFI tables, disable firmware watchdog, capture the memory map, and
/// transition ownership from UEFI firmware to Mahi Kernel via `ExitBootServices`.
///
/// # Safety
/// Must be called once from `efi_main` with the raw `image_handle` and `system_table`
/// passed by UEFI firmware according to UEFI 2.10 Section 4.1.
pub unsafe fn exit_uefi_boot_services(
    image_handle: Handle,
    system_table: *mut SystemTable,
) -> Result<BootInfo, UefiBootError> {
    if UEFI_EXITED.swap(true, Ordering::AcqRel) {
        return Err(UefiBootError::AlreadyExited);
    }
    if system_table.is_null() {
        return Err(UefiBootError::NullSystemTable);
    }

    // SAFETY: Caller passes firmware's `EFI_SYSTEM_TABLE` pointer; validated non-null above.
    let st = unsafe { &*system_table };
    if st.hdr.signature != EFI_SYSTEM_TABLE_SIGNATURE {
        return Err(UefiBootError::BadSystemTableSignature(st.hdr.signature));
    }
    if st.boot_services.is_null() {
        return Err(UefiBootError::NullBootServices);
    }

    // SAFETY: Validated non-null `EFI_BOOT_SERVICES` pointer from validated `SystemTable`.
    let bs = unsafe { &*st.boot_services };
    if bs.hdr.signature != EFI_BOOT_SERVICES_SIGNATURE {
        return Err(UefiBootError::BadBootServicesSignature(bs.hdr.signature));
    }

    let uefi_revision = st.hdr.revision;
    let firmware_revision = st.firmware_revision;

    // Locate ACPI RSDP physical address from EFI_SYSTEM_TABLE.ConfigurationTable (UEFI 2.10 §4.6).
    let acpi_rsdp_addr = if !st.configuration_table.is_null() && st.number_of_table_entries > 0 {
        let count = st.number_of_table_entries.min(256);
        // SAFETY: Validated `SystemTable` supplies `number_of_table_entries` `EFI_CONFIGURATION_TABLE` structs.
        let entries = unsafe {
            core::slice::from_raw_parts(st.configuration_table as *const ConfigurationTable, count)
        };
        find_acpi_rsdp(entries)
    } else {
        None
    };

    // Query EFI_LOADED_IMAGE_PROTOCOL (UEFI 2.10 Section 9.1) to capture our exact PE image
    // physical base and size for Stage 2 frame reservation and strict W^X section mapping.
    let mut loaded_image_ptr: *mut c_void = ptr::null_mut();
    // SAFETY: `bs.handle_protocol` is a validated UEFI 2.10 Section 7.3.7 function pointer.
    let li_status = unsafe {
        (bs.handle_protocol)(
            image_handle,
            &EFI_LOADED_IMAGE_PROTOCOL_GUID,
            &mut loaded_image_ptr,
        )
    };
    if !li_status.is_success() || loaded_image_ptr.is_null() {
        return Err(UefiBootError::LoadedImageProtocolFailed(li_status));
    }
    // SAFETY: Firmware returned a valid `EFI_LOADED_IMAGE_PROTOCOL` for `image_handle`.
    let loaded_image = unsafe { &*(loaded_image_ptr as *const LoadedImageProtocol) };
    let kernel_image_base = loaded_image.image_base as u64;
    let kernel_image_size = loaded_image.image_size;

    // Disable the UEFI 5-minute boot watchdog timer (UEFI 2.10 Section 7.5: timeout = 0 disables).
    // SAFETY: Validated `BootServices` function pointer; ignore non-fatal unsupported status.
    let _ = unsafe { (bs.set_watchdog_timer)(0, 0, 0, ptr::null()) };

    let buf_ptr = MEMORY_MAP_BUF.0.get() as *mut u8;

    // UEFI 2.10 Section 7.4.6: If `ExitBootServices` fails with `EFI_INVALID_PARAMETER`
    // because the memory map changed, re-fetch `GetMemoryMap` and retry immediately.
    let mut final_map_len = 0usize;
    let mut final_desc_size = 0usize;
    let mut final_desc_ver = 0u32;
    let mut last_exit_status = Status::INVALID_PARAMETER;

    for _attempt in 0..4 {
        let mut map_size = MEMORY_MAP_BUF_SIZE;
        let mut map_key = 0usize;
        let mut desc_size = 0usize;
        let mut desc_ver = 0u32;

        // SAFETY: `buf_ptr` points to a 64 KiB 16-byte-aligned static buffer; all out-pointers are valid.
        let status = unsafe {
            (bs.get_memory_map)(
                &mut map_size,
                buf_ptr,
                &mut map_key,
                &mut desc_size,
                &mut desc_ver,
            )
        };

        if status == Status::BUFFER_TOO_SMALL {
            return Err(UefiBootError::MemoryMapBufferTooSmall(map_size));
        }
        if !status.is_success() {
            return Err(UefiBootError::GetMemoryMapFailed(status));
        }
        if desc_ver != EFI_MEMORY_DESCRIPTOR_VERSION {
            return Err(UefiBootError::UnsupportedDescriptorVersion(desc_ver));
        }

        // SAFETY: Passing `image_handle` and fresh `map_key` returned by `GetMemoryMap`.
        let exit_status = unsafe { (bs.exit_boot_services)(image_handle, map_key) };
        if exit_status.is_success() {
            // Immediately mask hardware interrupts so no firmware timer IRQ fires before our IDT.
            cpu::disable_interrupts();
            final_map_len = map_size;
            final_desc_size = desc_size;
            final_desc_ver = desc_ver;
            last_exit_status = exit_status;
            break;
        }
        last_exit_status = exit_status;
    }

    if !last_exit_status.is_success() {
        return Err(UefiBootError::ExitBootServicesFailed(last_exit_status));
    }

    // SAFETY: `final_map_len <= MEMORY_MAP_BUF_SIZE` was written by `GetMemoryMap` into a `'static`
    // buffer and is never mutated again after `ExitBootServices`.
    let map_slice: &'static [u8] = unsafe { core::slice::from_raw_parts(buf_ptr, final_map_len) };
    let memory_summary =
        summarize_memory_map(map_slice, final_desc_size).map_err(UefiBootError::InvalidMemoryMap)?;

    Ok(BootInfo {
        uefi_revision,
        firmware_revision,
        kernel_image_base,
        kernel_image_size,
        acpi_rsdp_addr,
        descriptor_size: final_desc_size,
        descriptor_version: final_desc_ver,
        memory_map_bytes: final_map_len,
        memory_map: map_slice,
        memory_summary,
    })
}
