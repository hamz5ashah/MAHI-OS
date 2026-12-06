//! Stage 5 Legacy-Free VirtIO 1.x Block Driver (`virtio-blk-pci`, modern PCI transport, polled, RO).
//!
//! All PCI capability parsing, BAR decoding, feature negotiation, and split-virtqueue descriptor
//! chaining live in `#![forbid(unsafe_code)]` `mahi_arch::virtio`. This module confines `unsafe`
//! strictly to PCI Type 1 config-space port I/O (`0xCF8`/`0xCFC`), MMIO register access, and
//! identity-mapped DMA ring operations.
//!
//! Primary references:
//! - OASIS Virtual I/O Device (VIRTIO) Version 1.2 (§2.1, §2.7, §3.1.1, §4.1.2.1, §4.1.4, §5.2)
//! - PCI Local Bus Specification Rev. 3.0 §3.2.2.3.2 (`0xCF8`/`0xCFC` Configuration Mechanism #1).

use alloc::vec;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use mahi_arch::frame::{PhysFrame, PAGE_SIZE};
use mahi_arch::virtio::{
    blk_req, common_cfg, decode_pci_mmio_bar, negotiate_virtio_blk_ro_features,
    parse_virtio_pci_cap_bytes, pci_cmd, pci_config_addr, plan_blk_read_chain, select_queue_size,
    status, VirtioBlkReqHeader, VirtioPciCap, VirtioPciCaps, VirtqDesc, VirtqUsedElem,
    VIRTIO_BLK_SECTOR_SIZE, VIRTIO_PCI_DEVICE_ID_BLK_MODERN, VIRTIO_PCI_VENDOR_ID,
};

use crate::arch::io::{inl, outl};
use crate::mm;

const PCI_CONFIG_ADDRESS: u16 = 0x0CF8;
const PCI_CONFIG_DATA: u16 = 0x0CFC;
const MAX_DRIVER_QUEUE_SIZE: u16 = 16;

// Offsets inside the single 4 KiB split-virtqueue DMA frame (all alignments satisfy VirtIO §2.7).
const VQ_DESC_OFFSET: u64 = 0x000;  // 16 * 16B = 256B (16-byte aligned)
const VQ_AVAIL_OFFSET: u64 = 0x200; // 6 + 2 * 16 = 38B (2-byte aligned)
const VQ_USED_OFFSET: u64 = 0x400;  // 6 + 8 * 16 = 134B (4-byte aligned)

// Offsets inside the 4 KiB request-metadata DMA frame.
const REQ_HDR_OFFSET: u64 = 0x000;    // 16 bytes (`VirtioBlkReqHeader`)
const REQ_STATUS_OFFSET: u64 = 0x040; // 1 byte status

/// Read a 32-bit dword from PCI configuration space via Configuration Mechanism #1.
///
/// # Safety
/// Must be called in Ring 0 on a PC/q35 platform with standard `0xCF8`/`0xCFC` PCI config ports.
unsafe fn pci_read32(bus: u8, dev: u8, func: u8, offset: u8) -> u32 {
    // SAFETY: Standard PCI Mechanism #1 config space access; caller upholds Ring 0 platform invariant.
    unsafe {
        outl(PCI_CONFIG_ADDRESS, pci_config_addr(bus, dev, func, offset));
        inl(PCI_CONFIG_DATA)
    }
}

/// Write a 32-bit dword to PCI configuration space via Configuration Mechanism #1.
///
/// # Safety
/// Caller must ensure writing `val` to `(bus, dev, func, offset)` does not corrupt unrelated PCI state.
unsafe fn pci_write32(bus: u8, dev: u8, func: u8, offset: u8, val: u32) {
    // SAFETY: Standard PCI Mechanism #1 config space write; caller upholds target validity.
    unsafe {
        outl(PCI_CONFIG_ADDRESS, pci_config_addr(bus, dev, func, offset));
        outl(PCI_CONFIG_DATA, val);
    }
}

/// Read an 8-bit MMIO register at identity-mapped physical address `addr`.
///
/// # Safety
/// `addr` must be a valid, mapped `KernelMmio` device register address.
#[inline]
unsafe fn mmio_read8(addr: u64) -> u8 {
    // SAFETY: Caller guarantees valid mapped MMIO register address.
    unsafe { read_volatile(addr as *const u8) }
}

/// Write an 8-bit MMIO register at identity-mapped physical address `addr`.
///
/// # Safety
/// `addr` must be a valid, mapped `KernelMmio` device register address.
#[inline]
unsafe fn mmio_write8(addr: u64, val: u8) {
    // SAFETY: Caller guarantees valid mapped MMIO register address.
    unsafe { write_volatile(addr as *mut u8, val) }
}

/// Read a 16-bit MMIO register at identity-mapped physical address `addr`.
///
/// # Safety
/// `addr` must be a valid, 2-byte-aligned, mapped `KernelMmio` register address.
#[inline]
unsafe fn mmio_read16(addr: u64) -> u16 {
    // SAFETY: Caller guarantees valid aligned mapped MMIO register address.
    unsafe { read_volatile(addr as *const u16) }
}

/// Write a 16-bit MMIO register at identity-mapped physical address `addr`.
///
/// # Safety
/// `addr` must be a valid, 2-byte-aligned, mapped `KernelMmio` register address.
#[inline]
unsafe fn mmio_write16(addr: u64, val: u16) {
    // SAFETY: Caller guarantees valid aligned mapped MMIO register address.
    unsafe { write_volatile(addr as *mut u16, val) }
}

/// Read a 32-bit MMIO register at identity-mapped physical address `addr`.
///
/// # Safety
/// `addr` must be a valid, 4-byte-aligned, mapped `KernelMmio` register address.
#[inline]
unsafe fn mmio_read32(addr: u64) -> u32 {
    // SAFETY: Caller guarantees valid aligned mapped MMIO register address.
    unsafe { read_volatile(addr as *const u32) }
}

/// Write a 32-bit MMIO register at identity-mapped physical address `addr`.
///
/// # Safety
/// `addr` must be a valid, 4-byte-aligned, mapped `KernelMmio` register address.
#[inline]
unsafe fn mmio_write32(addr: u64, val: u32) {
    // SAFETY: Caller guarantees valid aligned mapped MMIO register address.
    unsafe { write_volatile(addr as *mut u32, val) }
}

/// Write a 64-bit MMIO register as two 32-bit little-endian writes (safe across all PCIe roots).
///
/// # Safety
/// `addr` must be a valid, 8-byte-aligned, mapped `KernelMmio` register address.
#[inline]
unsafe fn mmio_write64_split(addr: u64, val: u64) {
    // SAFETY: Caller guarantees valid aligned mapped 64-bit MMIO register.
    unsafe {
        mmio_write32(addr, val as u32);
        mmio_write32(addr + 4, (val >> 32) as u32);
    }
}

#[derive(Copy, Clone, Debug)]
pub struct PciLocation {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
}

/// Active legacy-free VirtIO 1.x read-only block device driver (polled mode).
pub struct VirtioBlkDevice {
    pub pci: PciLocation,
    pub capacity_sectors: u64,
    pub read_only: bool,
    pub queue_size: u16,
    common_base: u64,
    notify_addr: u64,
    vq_frame: PhysFrame,
    req_frame: PhysFrame,
    data_frame: PhysFrame,
    avail_idx: u16,
    last_used_idx: u16,
}

fn resolve_cap_phys(pci: PciLocation, cap: VirtioPciCap) -> Result<u64, &'static str> {
    let bar_reg = 0x10u8 + cap.bar * 4;
    // SAFETY: Reading BAR register of our discovered VirtIO PCI device in Ring 0.
    let bar_lo = unsafe { pci_read32(pci.bus, pci.dev, pci.func, bar_reg) };
    let bar_hi = if ((bar_lo >> 1) & 0x3) == 0x2 && cap.bar < 5 {
        // SAFETY: Reading upper 32 bits of a 64-bit BAR on our discovered VirtIO PCI device.
        Some(unsafe { pci_read32(pci.bus, pci.dev, pci.func, bar_reg + 4) })
    } else {
        None
    };
    let (bar_base, _is64) =
        decode_pci_mmio_bar(bar_lo, bar_hi).map_err(|_| "VirtIO BAR decode failed")?;
    let region_phys = bar_base
        .checked_add(cap.offset as u64)
        .ok_or("VirtIO BAR offset overflow")?;

    // Identity-map all 4 KiB pages covered by this MMIO capability region.
    let map_len = (cap.length as u64).max(64).min(64 * 1024);
    let start_page = region_phys & !(PAGE_SIZE - 1);
    let end_page = (region_phys + map_len + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
    let mut page = start_page;
    while page < end_page {
        mm::map_identity_mmio_page(page).map_err(|_| "failed to map VirtIO MMIO page")?;
        page += PAGE_SIZE;
    }

    Ok(region_phys)
}

impl VirtioBlkDevice {
    /// Discover and initialize the first legacy-free VirtIO 1.x block device (`0x1AF4:0x1042`)
    /// on PCI buses 0..=1 following OASIS VirtIO 1.2 §3.1.1.
    pub fn probe_and_init() -> Result<Self, &'static str> {
        let pci = Self::find_modern_blk_pci().ok_or("no legacy-free VirtIO 1.x block device found")?;

        // Enable Memory Space + Bus Master (DMA) + disable legacy INTx (polled mode).
        // SAFETY: Updating PCI Command register on our discovered VirtIO block device.
        unsafe {
            let cmd_sts = pci_read32(pci.bus, pci.dev, pci.func, 0x04);
            let cmd = (cmd_sts as u16)
                | pci_cmd::MEMORY_SPACE
                | pci_cmd::BUS_MASTER
                | pci_cmd::INTERRUPT_DISABLE;
            pci_write32(pci.bus, pci.dev, pci.func, 0x04, (cmd_sts & 0xFFFF_0000) | cmd as u32);
        }

        let caps = Self::parse_pci_capabilities(pci)?;
        if !caps.is_complete_blk() {
            return Err("VirtIO PCI device missing required modern capabilities");
        }

        let common_cap = caps.common.ok_or("missing COMMON_CFG")?;
        let notify_cap = caps.notify.ok_or("missing NOTIFY_CFG")?;
        let device_cap = caps.device.ok_or("missing DEVICE_CFG")?;

        let common_base = resolve_cap_phys(pci, common_cap)?;
        let notify_base = resolve_cap_phys(pci, notify_cap)?;
        let device_base = resolve_cap_phys(pci, device_cap)?;

        // VirtIO 1.2 §3.1.1 Device Initialization Sequence:
        // 1. Reset device (status = 0).
        // SAFETY: `common_base` is mapped `KernelMmio` for `virtio_pci_common_cfg`.
        unsafe {
            mmio_write8(common_base + common_cfg::DEVICE_STATUS as u64, status::RESET);
            for _ in 0..100_000 {
                if mmio_read8(common_base + common_cfg::DEVICE_STATUS as u64) == 0 {
                    break;
                }
                core::hint::spin_loop();
            }

            // 2. Set ACKNOWLEDGE, then DRIVER.
            mmio_write8(common_base + common_cfg::DEVICE_STATUS as u64, status::ACKNOWLEDGE);
            mmio_write8(
                common_base + common_cfg::DEVICE_STATUS as u64,
                status::ACKNOWLEDGE | status::DRIVER,
            );

            // 3. Read 64-bit device features and negotiate legacy-free VirtIO 1.x RO features.
            mmio_write32(common_base + common_cfg::DEVICE_FEATURE_SELECT as u64, 0);
            let feat_lo = mmio_read32(common_base + common_cfg::DEVICE_FEATURE as u64) as u64;
            mmio_write32(common_base + common_cfg::DEVICE_FEATURE_SELECT as u64, 1);
            let feat_hi = mmio_read32(common_base + common_cfg::DEVICE_FEATURE as u64) as u64;
            let offered = feat_lo | (feat_hi << 32);

            let accepted = negotiate_virtio_blk_ro_features(offered)
                .map_err(|_| "VirtIO device failed VERSION_1 feature negotiation")?;

            mmio_write32(common_base + common_cfg::DRIVER_FEATURE_SELECT as u64, 0);
            mmio_write32(common_base + common_cfg::DRIVER_FEATURE as u64, accepted as u32);
            mmio_write32(common_base + common_cfg::DRIVER_FEATURE_SELECT as u64, 1);
            mmio_write32(
                common_base + common_cfg::DRIVER_FEATURE as u64,
                (accepted >> 32) as u32,
            );

            // 4. Set FEATURES_OK and verify device accepted it.
            let st_feat = status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK;
            mmio_write8(common_base + common_cfg::DEVICE_STATUS as u64, st_feat);
            let verify = mmio_read8(common_base + common_cfg::DEVICE_STATUS as u64);
            if (verify & status::FEATURES_OK) == 0 {
                mmio_write8(common_base + common_cfg::DEVICE_STATUS as u64, status::FAILED);
                return Err("VirtIO device rejected FEATURES_OK");
            }

            // Read 64-bit sector capacity from `virtio_blk_config` (`DEVICE_CFG + 0x00`).
            let cap_lo = mmio_read32(device_base) as u64;
            let cap_hi = mmio_read32(device_base + 4) as u64;
            let capacity_sectors = cap_lo | (cap_hi << 32);
            let read_only = (accepted & mahi_arch::virtio::features::VIRTIO_BLK_F_RO) != 0;

            // 5. Configure split virtqueue 0 using a zeroed identity-mapped physical DMA frame.
            mmio_write16(common_base + common_cfg::QUEUE_SELECT as u64, 0);
            let dev_q_size = mmio_read16(common_base + common_cfg::QUEUE_SIZE as u64);
            let queue_size = select_queue_size(dev_q_size, MAX_DRIVER_QUEUE_SIZE)
                .map_err(|_| "VirtIO queue 0 invalid size")?;
            mmio_write16(common_base + common_cfg::QUEUE_SIZE as u64, queue_size);

            let vq_frame = mm::alloc_zeroed_dma_frame().ok_or("out of DMA frames for virtqueue")?;
            let req_frame = mm::alloc_zeroed_dma_frame().ok_or("out of DMA frames for blk req")?;
            let data_frame = mm::alloc_zeroed_dma_frame().ok_or("out of DMA frames for blk data")?;

            let vq_phys = vq_frame.start_address();
            mmio_write64_split(common_base + common_cfg::QUEUE_DESC as u64, vq_phys + VQ_DESC_OFFSET);
            mmio_write64_split(
                common_base + common_cfg::QUEUE_DRIVER as u64,
                vq_phys + VQ_AVAIL_OFFSET,
            );
            mmio_write64_split(
                common_base + common_cfg::QUEUE_DEVICE as u64,
                vq_phys + VQ_USED_OFFSET,
            );

            let queue_notify_off = mmio_read16(common_base + common_cfg::QUEUE_NOTIFY_OFF as u64);
            let notify_addr = notify_base
                + (queue_notify_off as u64) * (notify_cap.notify_off_multiplier as u64);
            mm::map_identity_mmio_page(notify_addr)
                .map_err(|_| "failed to map VirtIO queue notify page")?;

            mmio_write16(common_base + common_cfg::QUEUE_ENABLE as u64, 1);

            // 6. Set DRIVER_OK — device is now live.
            mmio_write8(
                common_base + common_cfg::DEVICE_STATUS as u64,
                st_feat | status::DRIVER_OK,
            );

            Ok(Self {
                pci,
                capacity_sectors,
                read_only,
                queue_size,
                common_base,
                notify_addr,
                vq_frame,
                req_frame,
                data_frame,
                avail_idx: 0,
                last_used_idx: 0,
            })
        }
    }

    fn find_modern_blk_pci() -> Option<PciLocation> {
        for bus in 0u8..=1 {
            for dev in 0u8..32 {
                for func in 0u8..8 {
                    // SAFETY: Standard PCI enumeration read at offset 0x00 (Vendor/Device ID).
                    let id = unsafe { pci_read32(bus, dev, func, 0x00) };
                    let vendor = (id & 0xFFFF) as u16;
                    if vendor == 0xFFFF {
                        if func == 0 {
                            break;
                        }
                        continue;
                    }
                    let device = ((id >> 16) & 0xFFFF) as u16;
                    if vendor == VIRTIO_PCI_VENDOR_ID && device == VIRTIO_PCI_DEVICE_ID_BLK_MODERN {
                        return Some(PciLocation { bus, dev, func });
                    }
                    if func == 0 {
                        // SAFETY: Reading Header Type at offset 0x0C to detect multi-function device.
                        let hdr = unsafe { pci_read32(bus, dev, 0, 0x0C) };
                        if ((hdr >> 16) & 0x80) == 0 {
                            break;
                        }
                    }
                }
            }
        }
        None
    }

    fn parse_pci_capabilities(pci: PciLocation) -> Result<VirtioPciCaps, &'static str> {
        // SAFETY: Reading PCI Status (offset 0x04) & Capabilities Pointer (offset 0x34).
        let (status_reg, cap_ptr_init) = unsafe {
            let st = (pci_read32(pci.bus, pci.dev, pci.func, 0x04) >> 16) as u16;
            let cp = (pci_read32(pci.bus, pci.dev, pci.func, 0x34) & 0xFC) as u8;
            (st, cp)
        };
        if (status_reg & (1 << 4)) == 0 || cap_ptr_init == 0 {
            return Err("VirtIO PCI device has no capability list");
        }

        let mut caps = VirtioPciCaps::default();
        let mut ptr = cap_ptr_init;
        let mut guard = 0usize;
        while ptr != 0 && guard < 48 {
            guard += 1;
            let mut raw = [0u8; 20];
            for dw in 0..5usize {
                let off = ptr.wrapping_add((dw * 4) as u8);
                // SAFETY: Reading 20-byte capability structure from PCI config space.
                let val = unsafe { pci_read32(pci.bus, pci.dev, pci.func, off) };
                raw[dw * 4..(dw + 1) * 4].copy_from_slice(&val.to_le_bytes());
            }
            if let Some(parsed) =
                parse_virtio_pci_cap_bytes(&raw).map_err(|_| "malformed VirtIO PCI capability")?
            {
                caps.record(parsed);
            }
            ptr = raw[1] & 0xFC;
        }
        Ok(caps)
    }

    /// Perform a polled VirtIO 1.x read of up to 8 contiguous 512-byte sectors (4 KiB max).
    fn read_chunk(&mut self, start_sector: u64, sector_count: usize, dst: &mut [u8]) -> Result<(), &'static str> {
        let byte_len = sector_count * VIRTIO_BLK_SECTOR_SIZE;
        if sector_count == 0 || byte_len > PAGE_SIZE as usize || dst.len() < byte_len {
            return Err("invalid VirtIO read chunk size");
        }
        if start_sector.saturating_add(sector_count as u64) > self.capacity_sectors {
            return Err("VirtIO read beyond device capacity");
        }

        let vq_phys = self.vq_frame.start_address();
        let hdr_phys = self.req_frame.start_address() + REQ_HDR_OFFSET;
        let status_phys = self.req_frame.start_address() + REQ_STATUS_OFFSET;
        let data_phys = self.data_frame.start_address();

        let header = VirtioBlkReqHeader::new_read(start_sector);
        let chain = plan_blk_read_chain(hdr_phys, data_phys, byte_len as u32, status_phys)
            .map_err(|_| "VirtIO read chain planning failed")?;

        // SAFETY: All DMA frames (`vq_frame`, `req_frame`, `data_frame`) are exclusively owned,
        // identity-mapped physical RAM frames; writes precede `SeqCst` fence + doorbell notify.
        unsafe {
            write_volatile(hdr_phys as *mut VirtioBlkReqHeader, header);
            write_volatile(status_phys as *mut u8, 0xFF);

            let desc_base = (vq_phys + VQ_DESC_OFFSET) as *mut VirtqDesc;
            for (i, d) in chain.iter().enumerate() {
                write_volatile(desc_base.add(i), *d);
            }

            let avail_base = vq_phys + VQ_AVAIL_OFFSET;
            let ring_slot = (self.avail_idx % self.queue_size) as u64;
            write_volatile((avail_base + 4 + ring_slot * 2) as *mut u16, 0u16);
            fence(Ordering::SeqCst);

            self.avail_idx = self.avail_idx.wrapping_add(1);
            write_volatile((avail_base + 2) as *mut u16, self.avail_idx);
            fence(Ordering::SeqCst);

            // Ring queue 0 notify doorbell.
            mmio_write16(self.notify_addr, 0);

            // Poll `used.idx` until device posts completion.
            let used_idx_ptr = (vq_phys + VQ_USED_OFFSET + 2) as *const u16;
            let mut completed = false;
            for _ in 0..50_000_000u32 {
                let u_idx = read_volatile(used_idx_ptr);
                if u_idx != self.last_used_idx {
                    completed = true;
                    break;
                }
                core::hint::spin_loop();
            }
            fence(Ordering::SeqCst);
            if !completed {
                return Err("VirtIO block read timed out polling used ring");
            }

            let used_slot = (self.last_used_idx % self.queue_size) as u64;
            let _used_elem = read_volatile(
                (vq_phys + VQ_USED_OFFSET + 4 + used_slot * core::mem::size_of::<VirtqUsedElem>() as u64)
                    as *const VirtqUsedElem,
            );
            self.last_used_idx = self.last_used_idx.wrapping_add(1);

            let st = read_volatile(status_phys as *const u8);
            if st != blk_req::STATUS_OK {
                return Err("VirtIO block request returned non-OK status");
            }

            let src_slice = core::slice::from_raw_parts(data_phys as *const u8, byte_len);
            dst[..byte_len].copy_from_slice(src_slice);
        }

        Ok(())
    }

    /// Read `sector_count` contiguous 512-byte sectors starting at `start_sector` into a heap `Vec<u8>`.
    pub fn read_sectors_vec(&mut self, start_sector: u64, sector_count: usize) -> Result<Vec<u8>, &'static str> {
        let total_bytes = sector_count
            .checked_mul(VIRTIO_BLK_SECTOR_SIZE)
            .ok_or("VirtIO sector byte size overflow")?;
        let mut buf = vec![0u8; total_bytes];
        let mut done = 0usize;
        while done < sector_count {
            let take = (sector_count - done).min(PAGE_SIZE as usize / VIRTIO_BLK_SECTOR_SIZE);
            let off = done * VIRTIO_BLK_SECTOR_SIZE;
            self.read_chunk(
                start_sector + done as u64,
                take,
                &mut buf[off..off + take * VIRTIO_BLK_SECTOR_SIZE],
            )?;
            done += take;
        }
        Ok(buf)
    }

    /// Reset the VirtIO device and return all DMA physical frames to the frame allocator.
    pub fn shutdown_and_reclaim(self) -> Result<(), &'static str> {
        // SAFETY: Resetting VirtIO device stops all DMA before reclaiming physical DMA frames.
        unsafe {
            mmio_write8(self.common_base + common_cfg::DEVICE_STATUS as u64, status::RESET);
            fence(Ordering::SeqCst);
        }
        mm::free_dma_frame(self.vq_frame)?;
        mm::free_dma_frame(self.req_frame)?;
        mm::free_dma_frame(self.data_frame)?;
        Ok(())
    }
}
