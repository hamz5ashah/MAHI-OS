//! Minimal, specification-verified UEFI 2.10 x64 ABI definitions and memory map parser.
//!
//! Primary references:
//! - UEFI Specification Version 2.10:
//!   - Section 2.3.4 (x64 Platforms / Calling Conventions)
//!   - Section 4.2 (`EFI_TABLE_HEADER`)
//!   - Section 4.3 (`EFI_SYSTEM_TABLE`)
//!   - Section 4.4 (`EFI_BOOT_SERVICES`)
//!   - Section 7.2 (`EFI_MEMORY_DESCRIPTOR`, `EFI_MEMORY_TYPE`, `GetMemoryMap`)
//!   - Section 7.4 (`ExitBootServices`)
//!   - Section 7.5 (`SetWatchdogTimer`)
//!   - Appendix D (`EFI_STATUS` error codes)
//! - Cross-checked against TianoCore EDK II `MdePkg/Include/Uefi/UefiSpec.h`.

use core::ffi::c_void;

/// Opaque UEFI handle (`EFI_HANDLE`, UEFI 2.10 Section 2.3.1).
pub type Handle = *mut c_void;

/// UEFI status code (`EFI_STATUS` = `UINTN`, UEFI 2.10 Appendix D).
#[repr(transparent)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Status(pub usize);

impl Status {
    /// Highest bit indicates an error status on 64-bit UEFI (`MAX_BIT = 1 << 63`).
    const ERROR_BIT: usize = 1usize << (usize::BITS - 1);

    pub const SUCCESS: Self = Self(0);
    pub const INVALID_PARAMETER: Self = Self(Self::ERROR_BIT | 2);
    pub const BUFFER_TOO_SMALL: Self = Self(Self::ERROR_BIT | 5);

    #[inline]
    pub const fn is_success(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn is_error(self) -> bool {
        (self.0 & Self::ERROR_BIT) != 0
    }
}

/// 64-bit ASCII signature helper (`SIGNATURE_64` in UEFI 2.10 / EDK II).
pub const fn signature_64(bytes: [u8; 8]) -> u64 {
    u64::from_le_bytes(bytes)
}

/// `EFI_SYSTEM_TABLE_SIGNATURE` = `"IBI SYST"` (UEFI 2.10 Section 4.3).
pub const EFI_SYSTEM_TABLE_SIGNATURE: u64 = signature_64(*b"IBI SYST");

/// `EFI_BOOT_SERVICES_SIGNATURE` = `"BOOTSERV"` (UEFI 2.10 Section 4.4).
pub const EFI_BOOT_SERVICES_SIGNATURE: u64 = signature_64(*b"BOOTSERV");

/// `EFI_MEMORY_DESCRIPTOR_VERSION` = 1 (UEFI 2.10 Section 7.2).
pub const EFI_MEMORY_DESCRIPTOR_VERSION: u32 = 1;

/// Standard UEFI 4 KiB page size in bytes (UEFI 2.10 Section 7.2).
pub const UEFI_PAGE_SIZE: u64 = 4096;

/// `EFI_TABLE_HEADER` (UEFI 2.10 Section 4.2, 24 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

/// `EFI_SYSTEM_TABLE` (UEFI 2.10 Section 4.3).
#[repr(C)]
pub struct SystemTable {
    pub hdr: TableHeader,
    pub firmware_vendor: *const u16,
    pub firmware_revision: u32,
    pub console_in_handle: Handle,
    pub con_in: *mut c_void,
    pub console_out_handle: Handle,
    pub con_out: *mut c_void,
    pub standard_error_handle: Handle,
    pub std_err: *mut c_void,
    pub runtime_services: *mut c_void,
    pub boot_services: *mut BootServices,
    pub number_of_table_entries: usize,
    pub configuration_table: *mut c_void,
}

/// `EFI_GET_MEMORY_MAP` function pointer type (UEFI 2.10 Section 7.2).
pub type GetMemoryMapFn = unsafe extern "efiapi" fn(
    memory_map_size: *mut usize,
    memory_map: *mut u8,
    map_key: *mut usize,
    descriptor_size: *mut usize,
    descriptor_version: *mut u32,
) -> Status;

/// `EFI_EXIT_BOOT_SERVICES` function pointer type (UEFI 2.10 Section 7.4).
pub type ExitBootServicesFn =
    unsafe extern "efiapi" fn(image_handle: Handle, map_key: usize) -> Status;

/// `EFI_SET_WATCHDOG_TIMER` function pointer type (UEFI 2.10 Section 7.5).
pub type SetWatchdogTimerFn = unsafe extern "efiapi" fn(
    timeout: usize,
    watchdog_code: u64,
    data_size: usize,
    watchdog_data: *const u16,
) -> Status;

/// `EFI_GUID` (UEFI 2.10 Section 2.3.1, 16 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

/// `EFI_LOADED_IMAGE_PROTOCOL_GUID` = `{5B1B31A1-9562-11D2-8E3F-00A0C969723B}`
/// (UEFI 2.10 Section 9.1).
pub const EFI_LOADED_IMAGE_PROTOCOL_GUID: Guid = Guid {
    data1: 0x5B1B_31A1,
    data2: 0x9562,
    data3: 0x11D2,
    data4: [0x8E, 0x3F, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B],
};

/// `EFI_ACPI_20_TABLE_GUID` = `{8868E871-E4F1-11D3-BC22-0080C73C8881}`
/// (UEFI 2.10 Section 4.6.1, ACPI 2.0+ RSDP).
pub const EFI_ACPI_20_TABLE_GUID: Guid = Guid {
    data1: 0x8868_E871,
    data2: 0xE4F1,
    data3: 0x11D3,
    data4: [0xBC, 0x22, 0x00, 0x80, 0xC7, 0x3C, 0x88, 0x81],
};

/// `ACPI_TABLE_GUID` = `{EB9D2D30-2D88-11D3-9A16-0090273FC14D}`
/// (UEFI 2.10 Section 4.6.1, legacy ACPI 1.0 RSDP fallback).
pub const ACPI_TABLE_GUID: Guid = Guid {
    data1: 0xEB9D_2D30,
    data2: 0x2D88,
    data3: 0x11D3,
    data4: [0x9A, 0x16, 0x00, 0x90, 0x27, 0x3F, 0xC1, 0x4D],
};

/// `EFI_CONFIGURATION_TABLE` (UEFI 2.10 Section 4.6, 24 bytes on x64).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ConfigurationTable {
    pub vendor_guid: Guid,
    pub vendor_table: *mut c_void,
}

/// Search UEFI Configuration Table entries for ACPI RSDP, preferring ACPI 2.0+ over ACPI 1.0.
pub fn find_acpi_rsdp(entries: &[ConfigurationTable]) -> Option<u64> {
    let mut legacy_v1: Option<u64> = None;
    for entry in entries {
        if entry.vendor_table.is_null() {
            continue;
        }
        if entry.vendor_guid == EFI_ACPI_20_TABLE_GUID {
            return Some(entry.vendor_table as u64);
        }
        if entry.vendor_guid == ACPI_TABLE_GUID && legacy_v1.is_none() {
            legacy_v1 = Some(entry.vendor_table as u64);
        }
    }
    legacy_v1
}

/// `EFI_LOADED_IMAGE_PROTOCOL` (UEFI 2.10 Section 9.1, x64 layout verified against EDK II `LoadedImage.h`).
#[repr(C)]
pub struct LoadedImageProtocol {
    pub revision: u32,
    pub parent_handle: Handle,
    pub system_table: *mut SystemTable,
    pub device_handle: Handle,
    pub file_path: *mut c_void,
    pub reserved: *mut c_void,
    pub load_options_size: u32,
    pub load_options: *mut c_void,
    pub image_base: *mut c_void,
    pub image_size: u64,
    pub image_code_type: u32,
    pub image_data_type: u32,
    pub unload: *const c_void,
}

/// `EFI_HANDLE_PROTOCOL` function pointer type (UEFI 2.10 Section 7.3.7).
pub type HandleProtocolFn = unsafe extern "efiapi" fn(
    handle: Handle,
    protocol: *const Guid,
    interface: *mut *mut c_void,
) -> Status;

/// `EFI_BOOT_SERVICES` (UEFI 2.10 Section 4.4.1, exact field order verified against EDK II `UefiSpec.h`).
///
/// Unused slots are typed as `*const c_void` while preserving exact ABI offsets.
#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,

    // Task Priority Services
    pub raise_tpl: *const c_void,
    pub restore_tpl: *const c_void,

    // Memory Services
    pub allocate_pages: *const c_void,
    pub free_pages: *const c_void,
    pub get_memory_map: GetMemoryMapFn,
    pub allocate_pool: *const c_void,
    pub free_pool: *const c_void,

    // Event & Timer Services
    pub create_event: *const c_void,
    pub set_timer: *const c_void,
    pub wait_for_event: *const c_void,
    pub signal_event: *const c_void,
    pub close_event: *const c_void,
    pub check_event: *const c_void,

    // Protocol Handler Services
    pub install_protocol_interface: *const c_void,
    pub reinstall_protocol_interface: *const c_void,
    pub uninstall_protocol_interface: *const c_void,
    pub handle_protocol: HandleProtocolFn,
    pub reserved: *const c_void,
    pub register_protocol_notify: *const c_void,
    pub locate_handle: *const c_void,
    pub locate_device_path: *const c_void,
    pub install_configuration_table: *const c_void,

    // Image Services
    pub load_image: *const c_void,
    pub start_image: *const c_void,
    pub exit: *const c_void,
    pub unload_image: *const c_void,
    pub exit_boot_services: ExitBootServicesFn,

    // Miscellaneous Services
    pub get_next_monotonic_count: *const c_void,
    pub stall: *const c_void,
    pub set_watchdog_timer: SetWatchdogTimerFn,

    // DriverSupport Services
    pub connect_controller: *const c_void,
    pub disconnect_controller: *const c_void,

    // Open and Close Protocol Services
    pub open_protocol: *const c_void,
    pub close_protocol: *const c_void,
    pub open_protocol_information: *const c_void,

    // Library Services
    pub protocols_per_handle: *const c_void,
    pub locate_handle_buffer: *const c_void,
    pub locate_protocol: *const c_void,
    pub install_multiple_protocol_interfaces: *const c_void,
    pub uninstall_multiple_protocol_interfaces: *const c_void,

    // 32-bit CRC Services
    pub calculate_crc32: *const c_void,

    // Miscellaneous Services
    pub copy_mem: *const c_void,
    pub set_mem: *const c_void,
    pub create_event_ex: *const c_void,
}

/// `EFI_MEMORY_TYPE` (UEFI 2.10 Section 7.2, Table 7-5).
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MemoryType {
    ReservedMemoryType = 0,
    LoaderCode = 1,
    LoaderData = 2,
    BootServicesCode = 3,
    BootServicesData = 4,
    RuntimeServicesCode = 5,
    RuntimeServicesData = 6,
    ConventionalMemory = 7,
    UnusableMemory = 8,
    AcpiReclaimMemory = 9,
    AcpiMemoryNvs = 10,
    MemoryMappedIo = 11,
    MemoryMappedIoPortSpace = 12,
    PalCode = 13,
    PersistentMemory = 14,
    UnacceptedMemoryType = 15,
}

impl MemoryType {
    pub const fn from_u32(raw: u32) -> Option<Self> {
        match raw {
            0 => Some(Self::ReservedMemoryType),
            1 => Some(Self::LoaderCode),
            2 => Some(Self::LoaderData),
            3 => Some(Self::BootServicesCode),
            4 => Some(Self::BootServicesData),
            5 => Some(Self::RuntimeServicesCode),
            6 => Some(Self::RuntimeServicesData),
            7 => Some(Self::ConventionalMemory),
            8 => Some(Self::UnusableMemory),
            9 => Some(Self::AcpiReclaimMemory),
            10 => Some(Self::AcpiMemoryNvs),
            11 => Some(Self::MemoryMappedIo),
            12 => Some(Self::MemoryMappedIoPortSpace),
            13 => Some(Self::PalCode),
            14 => Some(Self::PersistentMemory),
            15 => Some(Self::UnacceptedMemoryType),
            _ => None,
        }
    }

    /// Returns true if this region is usable RAM immediately after `ExitBootServices`.
    ///
    /// Per UEFI 2.10 Section 7.2 Table 7-6, `EfiConventionalMemory`, `EfiBootServicesCode`,
    /// and `EfiBootServicesData` may be reclaimed by the OS once `ExitBootServices` succeeds.
    pub const fn is_usable_after_exit(self) -> bool {
        matches!(
            self,
            Self::ConventionalMemory | Self::BootServicesCode | Self::BootServicesData
        )
    }
}

/// `EFI_MEMORY_DESCRIPTOR` (UEFI 2.10 Section 7.2, 40 bytes in C with 4B pad after `type_`).
///
/// Always iterate firmware memory maps using the runtime `descriptor_size` returned by
/// `GetMemoryMap()`, never `size_of::<MemoryDescriptor>()`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MemoryDescriptor {
    pub ty: u32,
    pub _pad: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub number_of_pages: u64,
    pub attribute: u64,
}

impl MemoryDescriptor {
    /// Minimum valid byte size of an `EFI_MEMORY_DESCRIPTOR` (40 bytes).
    pub const MIN_SIZE: usize = 40;

    /// Safely decode one descriptor from the start of a byte slice (little-endian x86_64).
    pub fn decode_from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::MIN_SIZE {
            return None;
        }
        Some(Self {
            ty: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            _pad: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            physical_start: u64::from_le_bytes([
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15],
            ]),
            virtual_start: u64::from_le_bytes([
                bytes[16], bytes[17], bytes[18], bytes[19], bytes[20], bytes[21], bytes[22],
                bytes[23],
            ]),
            number_of_pages: u64::from_le_bytes([
                bytes[24], bytes[25], bytes[26], bytes[27], bytes[28], bytes[29], bytes[30],
                bytes[31],
            ]),
            attribute: u64::from_le_bytes([
                bytes[32], bytes[33], bytes[34], bytes[35], bytes[36], bytes[37], bytes[38],
                bytes[39],
            ]),
        })
    }

    pub const fn memory_type(&self) -> Option<MemoryType> {
        MemoryType::from_u32(self.ty)
    }

    /// Byte length of this memory region, checked against `u64` overflow.
    pub const fn byte_len(&self) -> Option<u64> {
        self.number_of_pages.checked_mul(UEFI_PAGE_SIZE)
    }
}

/// Errors encountered while validating or summarizing a UEFI memory map buffer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MemoryMapError {
    /// `descriptor_size` is smaller than `MemoryDescriptor::MIN_SIZE` (40 bytes).
    DescriptorTooSmall,
    /// `map_len` is zero or not an exact multiple of `descriptor_size`.
    MisalignedMapLength,
    /// A descriptor had `number_of_pages == 0` or overflowed 64-bit byte accounting.
    InvalidDescriptorRange,
}

/// Aggregated summary of a UEFI memory map produced without heap allocation.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryMapSummary {
    pub descriptor_count: usize,
    pub conventional_bytes: u64,
    pub reclaimable_boot_bytes: u64,
    pub runtime_bytes: u64,
    pub acpi_reclaim_bytes: u64,
    pub total_usable_bytes: u64,
    pub highest_usable_addr: u64,
}

/// Safe iterator over raw UEFI memory map bytes stepping by firmware `descriptor_size`.
pub struct MemoryMapIter<'a> {
    buf: &'a [u8],
    descriptor_size: usize,
    offset: usize,
}

impl<'a> MemoryMapIter<'a> {
    pub fn new(buf: &'a [u8], descriptor_size: usize) -> Result<Self, MemoryMapError> {
        if descriptor_size < MemoryDescriptor::MIN_SIZE {
            return Err(MemoryMapError::DescriptorTooSmall);
        }
        if buf.is_empty() || buf.len() % descriptor_size != 0 {
            return Err(MemoryMapError::MisalignedMapLength);
        }
        Ok(Self {
            buf,
            descriptor_size,
            offset: 0,
        })
    }
}

impl<'a> Iterator for MemoryMapIter<'a> {
    type Item = MemoryDescriptor;

    fn next(&mut self) -> Option<Self::Item> {
        if self.offset + self.descriptor_size > self.buf.len() {
            return None;
        }
        let slice = &self.buf[self.offset..self.offset + self.descriptor_size];
        self.offset += self.descriptor_size;
        MemoryDescriptor::decode_from_bytes(slice)
    }
}

/// Validate and summarize a raw UEFI memory map buffer.
pub fn summarize_memory_map(
    buf: &[u8],
    descriptor_size: usize,
) -> Result<MemoryMapSummary, MemoryMapError> {
    let iter = MemoryMapIter::new(buf, descriptor_size)?;
    let mut summary = MemoryMapSummary::default();

    for desc in iter {
        if desc.number_of_pages == 0 {
            return Err(MemoryMapError::InvalidDescriptorRange);
        }
        let bytes = desc
            .byte_len()
            .ok_or(MemoryMapError::InvalidDescriptorRange)?;
        let end = desc
            .physical_start
            .checked_add(bytes)
            .ok_or(MemoryMapError::InvalidDescriptorRange)?;

        summary.descriptor_count += 1;

        match desc.memory_type() {
            Some(MemoryType::ConventionalMemory) => {
                summary.conventional_bytes = summary
                    .conventional_bytes
                    .checked_add(bytes)
                    .ok_or(MemoryMapError::InvalidDescriptorRange)?;
                summary.total_usable_bytes = summary
                    .total_usable_bytes
                    .checked_add(bytes)
                    .ok_or(MemoryMapError::InvalidDescriptorRange)?;
                if end > summary.highest_usable_addr {
                    summary.highest_usable_addr = end;
                }
            }
            Some(MemoryType::BootServicesCode | MemoryType::BootServicesData) => {
                summary.reclaimable_boot_bytes = summary
                    .reclaimable_boot_bytes
                    .checked_add(bytes)
                    .ok_or(MemoryMapError::InvalidDescriptorRange)?;
                summary.total_usable_bytes = summary
                    .total_usable_bytes
                    .checked_add(bytes)
                    .ok_or(MemoryMapError::InvalidDescriptorRange)?;
                if end > summary.highest_usable_addr {
                    summary.highest_usable_addr = end;
                }
            }
            Some(MemoryType::RuntimeServicesCode | MemoryType::RuntimeServicesData) => {
                summary.runtime_bytes = summary
                    .runtime_bytes
                    .checked_add(bytes)
                    .ok_or(MemoryMapError::InvalidDescriptorRange)?;
            }
            Some(MemoryType::AcpiReclaimMemory) => {
                summary.acpi_reclaim_bytes = summary
                    .acpi_reclaim_bytes
                    .checked_add(bytes)
                    .ok_or(MemoryMapError::InvalidDescriptorRange)?;
            }
            _ => {}
        }
    }

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{offset_of, size_of};

    #[test]
    fn uefi_table_offsets_match_spec_2_10() {
        // UEFI 2.10 Section 4.2
        assert_eq!(size_of::<TableHeader>(), 24);

        // UEFI 2.10 Section 4.3 (x64)
        assert_eq!(offset_of!(SystemTable, hdr), 0x00);
        assert_eq!(offset_of!(SystemTable, firmware_vendor), 0x18);
        assert_eq!(offset_of!(SystemTable, firmware_revision), 0x20);
        assert_eq!(offset_of!(SystemTable, console_in_handle), 0x28);
        assert_eq!(offset_of!(SystemTable, boot_services), 0x60);
        assert_eq!(offset_of!(SystemTable, number_of_table_entries), 0x68);
        assert_eq!(offset_of!(SystemTable, configuration_table), 0x70);

        // UEFI 2.10 Section 4.4.1 / EDK II UefiSpec.h (x64)
        assert_eq!(offset_of!(BootServices, hdr), 0x00);
        assert_eq!(offset_of!(BootServices, raise_tpl), 0x18);
        assert_eq!(offset_of!(BootServices, get_memory_map), 0x38);
        assert_eq!(offset_of!(BootServices, handle_protocol), 0x98);
        assert_eq!(offset_of!(BootServices, install_configuration_table), 0xC0);
        assert_eq!(offset_of!(BootServices, exit_boot_services), 0xE8);
        assert_eq!(offset_of!(BootServices, set_watchdog_timer), 0x100);
        assert_eq!(size_of::<BootServices>(), 0x178);

        // UEFI 2.10 Section 4.6 (`EFI_CONFIGURATION_TABLE`, x64)
        assert_eq!(size_of::<ConfigurationTable>(), 24);
        assert_eq!(offset_of!(ConfigurationTable, vendor_guid), 0x00);
        assert_eq!(offset_of!(ConfigurationTable, vendor_table), 0x10);

        // UEFI 2.10 Section 9.1 (`EFI_LOADED_IMAGE_PROTOCOL`, x64)
        assert_eq!(size_of::<Guid>(), 16);
        assert_eq!(offset_of!(LoadedImageProtocol, image_base), 0x40);
        assert_eq!(offset_of!(LoadedImageProtocol, image_size), 0x48);
        assert_eq!(size_of::<LoadedImageProtocol>(), 0x60);

        // UEFI 2.10 Section 7.2
        assert_eq!(size_of::<MemoryDescriptor>(), 40);
        assert_eq!(offset_of!(MemoryDescriptor, physical_start), 8);
        assert_eq!(offset_of!(MemoryDescriptor, number_of_pages), 24);
    }

    #[test]
    fn finds_acpi_20_rsdp_before_legacy_acpi_10() {
        let entries = [
            ConfigurationTable {
                vendor_guid: ACPI_TABLE_GUID,
                vendor_table: 0x000F_0000 as *mut c_void,
            },
            ConfigurationTable {
                vendor_guid: EFI_ACPI_20_TABLE_GUID,
                vendor_table: 0x07FE_0000 as *mut c_void,
            },
        ];
        assert_eq!(find_acpi_rsdp(&entries), Some(0x07FE_0000));
        assert_eq!(find_acpi_rsdp(&entries[..1]), Some(0x000F_0000));
        assert_eq!(find_acpi_rsdp(&[]), None);
    }

    #[test]
    fn uefi_signatures_and_status_codes() {
        assert_eq!(EFI_SYSTEM_TABLE_SIGNATURE, 0x5453_5953_2049_4249);
        assert_eq!(EFI_BOOT_SERVICES_SIGNATURE, 0x5652_4553_544F_4F42);
        assert!(Status::SUCCESS.is_success());
        assert!(!Status::SUCCESS.is_error());
        assert!(Status::BUFFER_TOO_SMALL.is_error());
        assert!(Status::INVALID_PARAMETER.is_error());
    }

    fn encode_desc(
        ty: u32,
        phys: u64,
        pages: u64,
        stride: usize,
        out: &mut Vec<u8>,
    ) {
        let start = out.len();
        out.resize(start + stride, 0);
        out[start..start + 4].copy_from_slice(&ty.to_le_bytes());
        out[start + 8..start + 16].copy_from_slice(&phys.to_le_bytes());
        out[start + 16..start + 24].copy_from_slice(&phys.to_le_bytes());
        out[start + 24..start + 32].copy_from_slice(&pages.to_le_bytes());
    }

    #[test]
    fn summarizes_padded_48_byte_descriptors() {
        // OVMF frequently returns descriptor_size == 48 (8 extra trailing bytes).
        let mut buf = Vec::new();
        encode_desc(MemoryType::ConventionalMemory as u32, 0x10_0000, 100, 48, &mut buf);
        encode_desc(MemoryType::BootServicesData as u32, 0x20_0000, 50, 48, &mut buf);
        encode_desc(MemoryType::RuntimeServicesCode as u32, 0x30_0000, 10, 48, &mut buf);
        encode_desc(MemoryType::AcpiReclaimMemory as u32, 0x40_0000, 4, 48, &mut buf);

        let summary = summarize_memory_map(&buf, 48).expect("valid memory map");
        assert_eq!(summary.descriptor_count, 4);
        assert_eq!(summary.conventional_bytes, 100 * 4096);
        assert_eq!(summary.reclaimable_boot_bytes, 50 * 4096);
        assert_eq!(summary.runtime_bytes, 10 * 4096);
        assert_eq!(summary.acpi_reclaim_bytes, 4 * 4096);
        assert_eq!(summary.total_usable_bytes, 150 * 4096);
        assert_eq!(summary.highest_usable_addr, 0x20_0000 + 50 * 4096);
    }

    #[test]
    fn rejects_malformed_memory_maps() {
        assert_eq!(
            summarize_memory_map(&[0u8; 40], 32),
            Err(MemoryMapError::DescriptorTooSmall)
        );
        assert_eq!(
            summarize_memory_map(&[0u8; 45], 40),
            Err(MemoryMapError::MisalignedMapLength)
        );
        assert_eq!(
            summarize_memory_map(&[], 40),
            Err(MemoryMapError::MisalignedMapLength)
        );

        let mut zero_pages = Vec::new();
        encode_desc(MemoryType::ConventionalMemory as u32, 0x1000, 0, 40, &mut zero_pages);
        assert_eq!(
            summarize_memory_map(&zero_pages, 40),
            Err(MemoryMapError::InvalidDescriptorRange)
        );

        let mut overflow = Vec::new();
        encode_desc(
            MemoryType::ConventionalMemory as u32,
            u64::MAX - 4095,
            2,
            40,
            &mut overflow,
        );
        assert_eq!(
            summarize_memory_map(&overflow, 40),
            Err(MemoryMapError::InvalidDescriptorRange)
        );
    }
}
