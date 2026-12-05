//! Pure, hardware-independent `no_std` architecture primitives for Mahi Kernel.
//!
//! All code in this crate is `#![forbid(unsafe_code)]` and unit-tested on the host
//! (`cargo test -p mahi-arch`) before being linked into the bare-metal UEFI kernel.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod gdt;
pub mod idt;
pub mod security;
pub mod serial_regs;
pub mod uefi_abi;
