//! Pure `#![forbid(unsafe_code)]` VirtIO 1.x (legacy-free modern PCI) block device definitions,
//! PCI capability parser, feature negotiation, and split-virtqueue descriptor planner.
//!
//! Primary references:
//! - OASIS Virtual I/O Device (VIRTIO) Version 1.2 (01 July 2022):
//!   - §2.1 Device Status Field
//!   - §2.7 Split Virtqueues (`virtq_desc`, `virtq_avail`, `virtq_used`)
//!   - §3.1.1 Driver Requirements: Device Initialization
//!   - §4.1.2.1 PCI Device Discovery (`Vendor 0x1AF4`, modern block `Device 0x1042`)
//!   - §4.1.4 Virtio Structure PCI Capabilities (`COMMON_CFG`, `NOTIFY_CFG`, `ISR_CFG`, `DEVICE_CFG`)
//!   - §5.2 Block Device (`VIRTIO_BLK_F_RO`, `VIRTIO_BLK_T_IN`, `VIRTIO_BLK_S_OK`)
//! - PCI Local Bus Specification Rev. 3.0 §3.2.2.3.2 (Configuration Mechanism #1 `0xCF8`/`0xCFC`).

/// VirtIO PCI Vendor ID (OASIS VirtIO 1.2 §4.1.2.1).
pub const VIRTIO_PCI_VENDOR_ID: u16 = 0x1AF4;
/// Modern (non-transitional, legacy-free) VirtIO Block Device PCI ID: `0x1040 + 2` (§4.1.2.1).
pub const VIRTIO_PCI_DEVICE_ID_BLK_MODERN: u16 = 0x1042;
/// Standard VirtIO block sector size in bytes (§5.2.4).
pub const VIRTIO_BLK_SECTOR_SIZE: usize = 512;

/// PCI Vendor-Specific Capability ID used by VirtIO 1.x (§4.1.4).
pub const PCI_CAP_ID_VENDOR_SPECIFIC: u8 = 0x09;

/// PCI Command Register bits (PCI Local Bus Spec §6.2.2).
pub mod pci_cmd {
    pub const MEMORY_SPACE: u16 = 1 << 1;
    pub const BUS_MASTER: u16 = 1 << 2;
    pub const INTERRUPT_DISABLE: u16 = 1 << 10;
}

/// VirtIO PCI capability `cfg_type` values (§4.1.4).
pub mod cap_type {
    pub const COMMON_CFG: u8 = 1;
    pub const NOTIFY_CFG: u8 = 2;
    pub const ISR_CFG: u8 = 3;
    pub const DEVICE_CFG: u8 = 4;
}

/// VirtIO Device Status bits (§2.1).
pub mod status {
    pub const RESET: u8 = 0x00;
    pub const ACKNOWLEDGE: u8 = 0x01;
    pub const DRIVER: u8 = 0x02;
    pub const DRIVER_OK: u8 = 0x04;
    pub const FEATURES_OK: u8 = 0x08;
    pub const FAILED: u8 = 0x80;
}

/// VirtIO Feature bits (§5.2.3, §6).
pub mod features {
    /// Block device is read-only (feature bit 5, word 0).
    pub const VIRTIO_BLK_F_RO: u64 = 1 << 5;
    /// Mandatory VirtIO 1.x compliance feature bit (feature bit 32, word 1 bit 0).
    pub const VIRTIO_F_VERSION_1: u64 = 1 << 32;
}

/// VirtIO `virtio_pci_common_cfg` byte offsets (§4.1.4.3).
pub mod common_cfg {
    pub const DEVICE_FEATURE_SELECT: usize = 0x00;
    pub const DEVICE_FEATURE: usize = 0x04;
    pub const DRIVER_FEATURE_SELECT: usize = 0x08;
    pub const DRIVER_FEATURE: usize = 0x0C;
    pub const CONFIG_MSIX_VECTOR: usize = 0x10;
    pub const NUM_QUEUES: usize = 0x12;
    pub const DEVICE_STATUS: usize = 0x14;
    pub const CONFIG_GENERATION: usize = 0x15;
    pub const QUEUE_SELECT: usize = 0x16;
    pub const QUEUE_SIZE: usize = 0x18;
    pub const QUEUE_MSIX_VECTOR: usize = 0x1A;
    pub const QUEUE_ENABLE: usize = 0x1C;
    pub const QUEUE_NOTIFY_OFF: usize = 0x1E;
    pub const QUEUE_DESC: usize = 0x20;
    pub const QUEUE_DRIVER: usize = 0x28;
    pub const QUEUE_DEVICE: usize = 0x30;
}

/// Split Virtqueue descriptor flags (§2.7.5).
pub mod desc_flags {
    /// Buffer continues via the `next` field.
    pub const NEXT: u16 = 1;
    /// Buffer is device-writable (otherwise device-readable).
    pub const WRITE: u16 = 2;
}

/// VirtIO Block request types & status codes (§5.2.6).
pub mod blk_req {
    pub const TYPE_IN: u32 = 0; // Read from device
    pub const STATUS_OK: u8 = 0;
    pub const STATUS_IOERR: u8 = 1;
    pub const STATUS_UNSUPP: u8 = 2;
}

/// Split Virtqueue Descriptor (`struct virtq_desc`, §2.7.5, 16 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct VirtqDesc {
    pub addr: u64,
    pub len: u32,
    pub flags: u16,
    pub next: u16,
}

/// Split Virtqueue Used Ring Element (`struct virtq_used_elem`, §2.7.8, 8 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct VirtqUsedElem {
    pub id: u32,
    pub len: u32,
}

/// VirtIO Block Request Header (`struct virtio_blk_req` prefix, §5.2.6, 16 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct VirtioBlkReqHeader {
    pub req_type: u32,
    pub reserved: u32,
    pub sector: u64,
}

impl VirtioBlkReqHeader {
    pub const fn new_read(sector: u64) -> Self {
        Self {
            req_type: blk_req::TYPE_IN,
            reserved: 0,
            sector,
        }
    }
}

/// Parsed single VirtIO PCI capability descriptor (§4.1.4).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct VirtioPciCap {
    pub cfg_type: u8,
    pub bar: u8,
    pub offset: u32,
    pub length: u32,
    pub notify_off_multiplier: u32,
}

/// Resolved VirtIO 1.x PCI capability locations across BARs.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct VirtioPciCaps {
    pub common: Option<VirtioPciCap>,
    pub notify: Option<VirtioPciCap>,
    pub isr: Option<VirtioPciCap>,
    pub device: Option<VirtioPciCap>,
}

impl VirtioPciCaps {
    pub fn record(&mut self, cap: VirtioPciCap) {
        match cap.cfg_type {
            cap_type::COMMON_CFG if self.common.is_none() => self.common = Some(cap),
            cap_type::NOTIFY_CFG if self.notify.is_none() => self.notify = Some(cap),
            cap_type::ISR_CFG if self.isr.is_none() => self.isr = Some(cap),
            cap_type::DEVICE_CFG if self.device.is_none() => self.device = Some(cap),
            _ => {}
        }
    }

    pub const fn is_complete_blk(&self) -> bool {
        self.common.is_some() && self.notify.is_some() && self.device.is_some()
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum VirtioError {
    InvalidCapability,
    IoSpaceBarUnsupported,
    ZeroBarAddress,
    MissingVersion1Feature,
    InvalidQueueSize,
    InvalidReadLength,
}

/// Encode a PCI Configuration Mechanism #1 (`0xCF8`) address dword
/// (PCI Local Bus Spec Rev. 3.0 §3.2.2.3.2).
#[inline]
pub const fn pci_config_addr(bus: u8, dev: u8, func: u8, offset: u8) -> u32 {
    0x8000_0000u32
        | ((bus as u32) << 16)
        | (((dev as u32) & 0x1F) << 11)
        | (((func as u32) & 0x07) << 8)
        | ((offset as u32) & 0xFC)
}

/// Parse a 20-byte slice read from PCI configuration space starting at a capability offset.
/// Returns `Ok(Some(cap))` for a valid VirtIO 1.x PCI capability, `Ok(None)` if not vendor-specific.
pub fn parse_virtio_pci_cap_bytes(raw: &[u8; 20]) -> Result<Option<VirtioPciCap>, VirtioError> {
    let cap_vndr = raw[0];
    if cap_vndr != PCI_CAP_ID_VENDOR_SPECIFIC {
        return Ok(None);
    }
    let cap_len = raw[2];
    let cfg_type = raw[3];
    let bar = raw[4];
    if cap_len < 16 || bar > 5 {
        return Err(VirtioError::InvalidCapability);
    }
    let offset = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let length = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
    let notify_off_multiplier = if cfg_type == cap_type::NOTIFY_CFG {
        if cap_len < 20 {
            return Err(VirtioError::InvalidCapability);
        }
        u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]])
    } else {
        0
    };

    Ok(Some(VirtioPciCap {
        cfg_type,
        bar,
        offset,
        length,
        notify_off_multiplier,
    }))
}

/// Decode a 32-bit or 64-bit PCI Memory Space BAR value (rejecting I/O BARs and zero BARs).
pub fn decode_pci_mmio_bar(bar_lo: u32, bar_hi: Option<u32>) -> Result<(u64, bool), VirtioError> {
    if (bar_lo & 1) != 0 {
        return Err(VirtioError::IoSpaceBarUnsupported);
    }
    let mem_type = (bar_lo >> 1) & 0x3;
    let is_64bit = mem_type == 0x2;
    let lo_masked = (bar_lo & !0xFu32) as u64;
    let base = if is_64bit {
        let hi = bar_hi.ok_or(VirtioError::InvalidCapability)? as u64;
        (hi << 32) | lo_masked
    } else {
        lo_masked
    };
    if base == 0 {
        return Err(VirtioError::ZeroBarAddress);
    }
    Ok((base, is_64bit))
}

/// Validate offered 64-bit device features for a legacy-free VirtIO 1.x read-only block driver.
/// Requires `VIRTIO_F_VERSION_1` (bit 32) and accepts `VIRTIO_BLK_F_RO` if offered.
pub fn negotiate_virtio_blk_ro_features(device_features: u64) -> Result<u64, VirtioError> {
    if (device_features & features::VIRTIO_F_VERSION_1) == 0 {
        return Err(VirtioError::MissingVersion1Feature);
    }
    let mut driver_features = features::VIRTIO_F_VERSION_1;
    if (device_features & features::VIRTIO_BLK_F_RO) != 0 {
        driver_features |= features::VIRTIO_BLK_F_RO;
    }
    Ok(driver_features)
}

/// Choose a valid power-of-two split-virtqueue size bounded by `max_driver_queue`.
pub fn select_queue_size(device_max: u16, max_driver_queue: u16) -> Result<u16, VirtioError> {
    if device_max < 4 || max_driver_queue < 4 {
        return Err(VirtioError::InvalidQueueSize);
    }
    let limit = device_max.min(max_driver_queue);
    let mut size = 1u16;
    while size.saturating_mul(2) <= limit {
        size *= 2;
    }
    if size < 4 {
        return Err(VirtioError::InvalidQueueSize);
    }
    Ok(size)
}

/// Build the canonical 3-descriptor split-virtqueue chain for a VirtIO block READ (`VIRTIO_BLK_T_IN`):
/// - desc `0`: 16-byte `VirtioBlkReqHeader` (device-readable, `NEXT -> 1`)
/// - desc `1`: `data_len`-byte sector payload (device-writable, `NEXT -> 2`)
/// - desc `2`: 1-byte status byte (device-writable, terminal)
pub fn plan_blk_read_chain(
    header_phys: u64,
    data_phys: u64,
    data_len: u32,
    status_phys: u64,
) -> Result<[VirtqDesc; 3], VirtioError> {
    if data_len == 0 || (data_len as usize) % VIRTIO_BLK_SECTOR_SIZE != 0 {
        return Err(VirtioError::InvalidReadLength);
    }
    Ok([
        VirtqDesc {
            addr: header_phys,
            len: 16,
            flags: desc_flags::NEXT,
            next: 1,
        },
        VirtqDesc {
            addr: data_phys,
            len: data_len,
            flags: desc_flags::WRITE | desc_flags::NEXT,
            next: 2,
        },
        VirtqDesc {
            addr: status_phys,
            len: 1,
            flags: desc_flags::WRITE,
            next: 0,
        },
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    #[test]
    fn virtio_struct_sizes_and_pci_config_addr_match_spec() {
        assert_eq!(size_of::<VirtqDesc>(), 16);
        assert_eq!(size_of::<VirtqUsedElem>(), 8);
        assert_eq!(size_of::<VirtioBlkReqHeader>(), 16);
        assert_eq!(pci_config_addr(0, 3, 0, 0x00), 0x8000_1800);
        assert_eq!(pci_config_addr(0, 4, 0, 0x34), 0x8000_2034);
    }

    #[test]
    fn parses_virtio_pci_capabilities_and_bars() {
        let mut raw_notify = [0u8; 20];
        raw_notify[0] = PCI_CAP_ID_VENDOR_SPECIFIC;
        raw_notify[1] = 0x60;
        raw_notify[2] = 20;
        raw_notify[3] = cap_type::NOTIFY_CFG;
        raw_notify[4] = 4;
        raw_notify[8..12].copy_from_slice(&0x3000u32.to_le_bytes());
        raw_notify[12..16].copy_from_slice(&0x1000u32.to_le_bytes());
        raw_notify[16..20].copy_from_slice(&4u32.to_le_bytes());

        let cap = parse_virtio_pci_cap_bytes(&raw_notify).unwrap().unwrap();
        assert_eq!(cap.cfg_type, cap_type::NOTIFY_CFG);
        assert_eq!(cap.bar, 4);
        assert_eq!(cap.offset, 0x3000);
        assert_eq!(cap.notify_off_multiplier, 4);

        // 64-bit MMIO BAR
        let (addr64, is64) = decode_pci_mmio_bar(0xFE00_000C, Some(0x0000_0038)).unwrap();
        assert!(is64);
        assert_eq!(addr64, 0x0000_0038_FE00_0000);

        // Reject I/O BAR
        assert_eq!(
            decode_pci_mmio_bar(0xC001, None),
            Err(VirtioError::IoSpaceBarUnsupported)
        );
    }

    #[test]
    fn negotiates_modern_version_1_and_plans_blk_read_chain() {
        assert_eq!(
            negotiate_virtio_blk_ro_features(features::VIRTIO_BLK_F_RO),
            Err(VirtioError::MissingVersion1Feature)
        );
        let negotiated = negotiate_virtio_blk_ro_features(
            features::VIRTIO_F_VERSION_1 | features::VIRTIO_BLK_F_RO | (1 << 10),
        )
        .unwrap();
        assert_eq!(
            negotiated,
            features::VIRTIO_F_VERSION_1 | features::VIRTIO_BLK_F_RO
        );
        assert_eq!(select_queue_size(256, 16).unwrap(), 16);
        assert_eq!(select_queue_size(12, 16).unwrap(), 8);

        let chain = plan_blk_read_chain(0x20_0000, 0x20_1000, 1024, 0x20_0010).unwrap();
        assert_eq!(chain[0].flags, desc_flags::NEXT);
        assert_eq!(chain[0].next, 1);
        assert_eq!(chain[1].flags, desc_flags::WRITE | desc_flags::NEXT);
        assert_eq!(chain[1].len, 1024);
        assert_eq!(chain[2].flags, desc_flags::WRITE);
        assert_eq!(chain[2].len, 1);

        assert_eq!(
            plan_blk_read_chain(0x20_0000, 0x20_1000, 513, 0x20_0010),
            Err(VirtioError::InvalidReadLength)
        );
    }
}
