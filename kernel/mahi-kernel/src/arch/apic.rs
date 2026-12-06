//! Audited legacy 8259A PIC disable, xAPIC Local APIC + I/O APIC MMIO driver,
//! and Intel 8254 PIT Channel 2 reference timer calibration.
//!
//! Primary references:
//! - Intel SDM Vol. 3A, Chapter 10 (Local APIC MMIO, `IA32_APIC_BASE`, SVR, LVT Timer, EOI)
//! - Intel 82093AA I/O APIC Datasheet, Sections 3.0–3.2
//! - Intel 8259A PIC Datasheet (ICW1–ICW4 & OCW1 masking)
//! - Intel 8254 PIT Datasheet (Channel 2 one-shot 10 ms gate on port `0x61`)

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU64, Ordering};

use mahi_arch::acpi::MadtInfo;
use mahi_arch::apic::{
    calibrate_lapic_initial_count, decode_ioapic_id, decode_ioapic_version, decode_lapic_id,
    decode_lapic_version, encode_apic_base_xapic, encode_lapic_svr, encode_lvt_timer, ioapic_reg,
    lapic_reg, pic8259, pit, vectors, LapicTimerDivide, LapicTimerMode, IA32_APIC_BASE_MSR,
    LAPIC_LVT_MASKED,
};

use crate::arch::cpu;
use crate::arch::io::{inb, io_wait, outb};
use crate::mm;

static LAPIC_MMIO_BASE: AtomicU64 = AtomicU64::new(0);

#[derive(Copy, Clone, Debug)]
pub struct ApicHardwareInfo {
    pub lapic_base: u64,
    pub lapic_id: u8,
    pub lapic_version: u8,
    pub lapic_max_lvt: u8,
    pub ioapic_id: u8,
    pub ioapic_version: u8,
    pub ioapic_redir_count: u8,
}

/// Remap legacy dual 8259A PICs to vectors `0x20..0x2F` (away from CPU exceptions `0..31`)
/// and mask all 16 IRQ lines (`OCW1 = 0xFF`) so only APIC interrupts can fire.
pub fn disable_legacy_8259_pic() {
    // SAFETY: Standard IBM PC / QEMU Q35 8259A PIC ports (`0x20/0x21`, `0xA0/0xA1`).
    unsafe {
        // Mask all IRQs before remapping
        outb(pic8259::MASTER_DATA, pic8259::MASK_ALL);
        outb(pic8259::SLAVE_DATA, pic8259::MASK_ALL);

        // ICW1: begin initialization sequence in cascade mode with ICW4
        outb(pic8259::MASTER_CMD, pic8259::ICW1_INIT_ICW4);
        io_wait();
        outb(pic8259::SLAVE_CMD, pic8259::ICW1_INIT_ICW4);
        io_wait();

        // ICW2: remap vector offsets to 0x20 (master) and 0x28 (slave)
        outb(pic8259::MASTER_DATA, 0x20);
        io_wait();
        outb(pic8259::SLAVE_DATA, 0x28);
        io_wait();

        // ICW3: tell master slave is at IRQ2 (bit 2 = 0x04), tell slave its cascade identity (2)
        outb(pic8259::MASTER_DATA, 0x04);
        io_wait();
        outb(pic8259::SLAVE_DATA, 0x02);
        io_wait();

        // ICW4: 8086/88 mode
        outb(pic8259::MASTER_DATA, pic8259::ICW4_8086);
        io_wait();
        outb(pic8259::SLAVE_DATA, pic8259::ICW4_8086);
        io_wait();

        // OCW1: mask every IRQ line permanently on both PICs
        outb(pic8259::MASTER_DATA, pic8259::MASK_ALL);
        outb(pic8259::SLAVE_DATA, pic8259::MASK_ALL);
    }
}

/// Read a 32-bit Local APIC MMIO register at 16-byte aligned `offset`.
///
/// # Safety
/// `LAPIC_MMIO_BASE` must be mapped uncacheable (`KernelMmio`) and `offset` must be a valid
/// 16-byte aligned LAPIC register offset `< 0x1000` (Intel SDM Vol. 3A Table 10-1).
#[inline]
unsafe fn lapic_read(offset: usize) -> u32 {
    let base = LAPIC_MMIO_BASE.load(Ordering::Acquire);
    debug_assert!(base != 0);
    // SAFETY: Caller guarantees `LAPIC_MMIO_BASE` is mapped UC and `offset` is a valid LAPIC register.
    unsafe { read_volatile((base as usize + offset) as *const u32) }
}

/// Write a 32-bit Local APIC MMIO register at 16-byte aligned `offset`.
///
/// # Safety
/// Same invariants as `lapic_read`, plus `val` must be a valid register value.
#[inline]
unsafe fn lapic_write(offset: usize, val: u32) {
    let base = LAPIC_MMIO_BASE.load(Ordering::Acquire);
    debug_assert!(base != 0);
    // SAFETY: Caller guarantees `LAPIC_MMIO_BASE` is mapped UC and `(offset, val)` is valid.
    unsafe { write_volatile((base as usize + offset) as *mut u32, val) }
}

/// Read an indirect 32-bit I/O APIC register via `IOREGSEL`/`IOWIN` (Intel 82093AA §3.1).
///
/// # Safety
/// `base` must be a mapped uncacheable (`KernelMmio`) I/O APIC page, `reg` a valid register index,
/// and caller must serialize access (`IF = 0` on single-core BSP).
#[inline]
unsafe fn ioapic_read(base: u64, reg: u32) -> u32 {
    // SAFETY: Caller guarantees `base` is mapped UC and IOREGSEL/IOWIN access is serialized.
    unsafe {
        write_volatile((base as usize + ioapic_reg::IOREGSEL) as *mut u32, reg);
        read_volatile((base as usize + ioapic_reg::IOWIN) as *const u32)
    }
}

/// Write an indirect 32-bit I/O APIC register via `IOREGSEL`/`IOWIN` (Intel 82093AA §3.1).
///
/// # Safety
/// Same invariants as `ioapic_read`, plus `val` must be a valid redirection/config value.
#[inline]
unsafe fn ioapic_write(base: u64, reg: u32, val: u32) {
    // SAFETY: Caller guarantees `base` is mapped UC and IOREGSEL/IOWIN access is serialized.
    unsafe {
        write_volatile((base as usize + ioapic_reg::IOREGSEL) as *mut u32, reg);
        write_volatile((base as usize + ioapic_reg::IOWIN) as *mut u32, val);
    }
}

/// Disable legacy 8259 PIC, map LAPIC + IOAPIC MMIO as uncacheable (`KernelMmio`),
/// enable the BSP Local APIC in xAPIC mode, and mask all I/O APIC redirection entries.
///
/// # Safety
/// Must be called once on the BSP after Stage 2 paging and IDT setup with interrupts disabled (`IF = 0`).
pub unsafe fn init_lapic_and_ioapic(madt: &MadtInfo) -> Result<ApicHardwareInfo, &'static str> {
    disable_legacy_8259_pic();

    let lapic_base = madt.lapic_addr;
    if lapic_base == 0 || (lapic_base & 0xFFF) != 0 {
        return Err("invalid MADT LAPIC physical address");
    }

    // 1. Identity-map LAPIC MMIO page as strong uncacheable (Intel SDM Vol. 3A §10.4.1).
    mm::map_identity_mmio_page(lapic_base).map_err(|_| "failed to map LAPIC MMIO page")?;
    LAPIC_MMIO_BASE.store(lapic_base, Ordering::Release);

    // 2. Ensure IA32_APIC_BASE MSR enables xAPIC MMIO mode at `lapic_base`.
    // SAFETY: `IA32_APIC_BASE` (0x1B) is architectural on all x86_64 CPUs with APIC.
    unsafe {
        let cur_msr = cpu::read_msr(IA32_APIC_BASE_MSR);
        let new_msr = encode_apic_base_xapic(cur_msr, lapic_base);
        if new_msr != cur_msr {
            cpu::write_msr(IA32_APIC_BASE_MSR, new_msr);
        }

        // Mask local LVT entries before enabling SVR.
        lapic_write(lapic_reg::LVT_TIMER, LAPIC_LVT_MASKED);
        lapic_write(lapic_reg::LVT_LINT0, LAPIC_LVT_MASKED);
        lapic_write(lapic_reg::LVT_LINT1, LAPIC_LVT_MASKED);
        lapic_write(lapic_reg::LVT_ERROR, LAPIC_LVT_MASKED);
        // Accept all interrupt priorities (TPR = 0).
        lapic_write(lapic_reg::TPR, 0);
        // Clear Error Status Register and enable LAPIC via SVR (spurious vector 0xFF, bit 8 = 1).
        lapic_write(lapic_reg::ESR, 0);
        lapic_write(
            lapic_reg::SVR,
            encode_lapic_svr(vectors::LAPIC_SPURIOUS, true),
        );
    }

    // SAFETY: LAPIC MMIO page was mapped UC and software-enabled via SVR above.
    let (lapic_id, lapic_version, lapic_max_lvt) = unsafe {
        let id = decode_lapic_id(lapic_read(lapic_reg::ID));
        let (ver, max_lvt) = decode_lapic_version(lapic_read(lapic_reg::VERSION));
        (id, ver, max_lvt)
    };

    // 3. Map and mask every I/O APIC discovered in MADT.
    let mut primary_ioapic = (0u8, 0u8, 0u8);
    for (idx, ioapic) in madt.io_apics().iter().enumerate() {
        let base = ioapic.mmio_addr as u64;
        if base == 0 || (base & 0xFFF) != 0 {
            continue;
        }
        mm::map_identity_mmio_page(base).map_err(|_| "failed to map IOAPIC MMIO page")?;
        // SAFETY: `base` is freshly mapped `KernelMmio` and verified from MADT Type 1 entry.
        unsafe {
            let hw_id = decode_ioapic_id(ioapic_read(base, ioapic_reg::ID));
            let (hw_ver, redir_count) = decode_ioapic_version(ioapic_read(base, ioapic_reg::VER));
            for irq in 0..redir_count {
                ioapic_write(base, ioapic_reg::redir_low_index(irq), ioapic_reg::REDIR_MASKED);
                ioapic_write(base, ioapic_reg::redir_high_index(irq), 0);
            }
            if idx == 0 {
                primary_ioapic = (hw_id, hw_ver, redir_count);
            }
        }
    }

    Ok(ApicHardwareInfo {
        lapic_base,
        lapic_id,
        lapic_version,
        lapic_max_lvt,
        ioapic_id: primary_ioapic.0,
        ioapic_version: primary_ioapic.1,
        ioapic_redir_count: primary_ioapic.2,
    })
}

/// Calibrate the Local APIC timer against an Intel 8254 PIT Channel 2 one-shot 10 ms reference
/// and start periodic interrupts at `target_hz` on vector `0x20`.
///
/// Returns the calibrated LAPIC `TIMER_INIT_COUNT`.
pub fn calibrate_and_start_lapic_timer(target_hz: u32) -> Result<u32, &'static str> {
    const CALIBRATION_WINDOW_MS: u32 = 10;
    let pit_reload =
        pit::reload_for_ms(CALIBRATION_WINDOW_MS).ok_or("invalid PIT calibration window")?;

    // SAFETY: Single-core BSP with LAPIC mapped & enabled and IF=0; uses standard 8254 PIT ports 0x42/0x43/0x61.
    let elapsed_10ms = unsafe {
        // Disable speaker output and lower PIT Channel 2 gate so reload does not start early.
        let mut port_b = inb(pit::PORT_B);
        port_b = (port_b & !(pit::PORT_B_SPEAKER_EN | pit::PORT_B_CH2_GATE)) | pit::PORT_B_CH2_GATE;
        outb(pit::PORT_B, port_b & !pit::PORT_B_CH2_GATE);

        // Program PIT Channel 2 in Mode 0 (one-shot interrupt on terminal count), lobyte/hibyte.
        outb(pit::MODE_CMD_PORT, pit::CMD_CH2_MODE0_LOHI);
        outb(pit::CH2_DATA_PORT, (pit_reload & 0xFF) as u8);
        outb(pit::CH2_DATA_PORT, (pit_reload >> 8) as u8);

        // Configure LAPIC timer: divide-by-16, masked one-shot, initial count = 0xFFFF_FFFF.
        lapic_write(lapic_reg::TIMER_DIVIDE_CFG, LapicTimerDivide::By16 as u32);
        lapic_write(
            lapic_reg::LVT_TIMER,
            encode_lvt_timer(vectors::LAPIC_TIMER, LapicTimerMode::OneShot, true),
        );

        // Raise PIT Ch2 gate (0 -> 1) and immediately start LAPIC countdown.
        outb(pit::PORT_B, port_b | pit::PORT_B_CH2_GATE);
        lapic_write(lapic_reg::TIMER_INIT_COUNT, u32::MAX);

        // Spin until PIT Channel 2 OUT2 (port 0x61 bit 5) rises after 10 ms.
        let mut guard: u32 = 0;
        while (inb(pit::PORT_B) & pit::PORT_B_CH2_OUT) == 0 {
            core::hint::spin_loop();
            guard = guard.wrapping_add(1);
            if guard > 50_000_000 {
                break;
            }
        }

        let remaining = lapic_read(lapic_reg::TIMER_CURR_COUNT);
        // Stop LAPIC timer and lower PIT gate.
        lapic_write(lapic_reg::TIMER_INIT_COUNT, 0);
        outb(pit::PORT_B, port_b & !pit::PORT_B_CH2_GATE);

        u32::MAX.saturating_sub(remaining)
    };

    let initial_count = calibrate_lapic_initial_count(
        elapsed_10ms,
        CALIBRATION_WINDOW_MS,
        target_hz,
    )
    .ok_or("LAPIC timer calibration returned 0 elapsed ticks")?;

    // Start periodic LAPIC timer on vector `0x20` (unmasked).
    // SAFETY: IDT gate `0x20` is installed before enabling interrupts.
    unsafe {
        lapic_write(lapic_reg::TIMER_DIVIDE_CFG, LapicTimerDivide::By16 as u32);
        lapic_write(
            lapic_reg::LVT_TIMER,
            encode_lvt_timer(vectors::LAPIC_TIMER, LapicTimerMode::Periodic, false),
        );
        lapic_write(lapic_reg::TIMER_INIT_COUNT, initial_count);
    }

    Ok(initial_count)
}

/// Signal End-Of-Interrupt (`EOI`) to the Local APIC (Intel SDM Vol. 3A §10.8.5).
#[inline]
pub fn lapic_eoi() {
    if LAPIC_MMIO_BASE.load(Ordering::Acquire) != 0 {
        // SAFETY: Writing 0 to LAPIC EOI (`0x0B0`) acknowledges the active APIC interrupt.
        unsafe {
            lapic_write(lapic_reg::EOI, 0);
        }
    }
}
