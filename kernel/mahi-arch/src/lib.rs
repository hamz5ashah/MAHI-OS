//! Pure, hardware-independent `no_std` architecture primitives for Mahi Kernel.
//!
//! All code in this crate is `#![forbid(unsafe_code)]` and unit-tested on the host
//! (`cargo test -p mahi-arch`) before being linked into the bare-metal UEFI kernel.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod acpi;
pub mod apic;
pub mod elf;
pub mod frame;
pub mod gdt;
pub mod heap;
pub mod idt;
pub mod paging;
pub mod pe;
pub mod sched;
pub mod security;
pub mod serial_regs;
pub mod syscall;
pub mod tar;
pub mod uefi_abi;
pub mod virtio;
