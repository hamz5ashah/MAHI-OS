//! Spin-locked `#[global_allocator]` wrapping `mahi_arch::heap::FreeListHeap`.
//!
//! Backed by a dedicated virtual heap region mapped RW+NX between unmapped 4 KiB
//! lower and upper guard pages by Stage 2 paging (`mm/mod.rs`).

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};

use mahi_arch::heap::{FreeListHeap, HeapError, HeapStats};

use crate::arch::cpu;

struct InnerHeap {
    base_va: usize,
    engine: FreeListHeap,
}

pub struct KernelGlobalAllocator {
    lock: AtomicBool,
    inner: UnsafeCell<InnerHeap>,
}

// SAFETY: Access to `inner` is serialized by `self.lock` under `cpu::without_interrupts`
// (IRQ-safe on single-core Stage 3 preemption and spinlock-safe for future SMP stages).
unsafe impl Sync for KernelGlobalAllocator {}

impl KernelGlobalAllocator {
    pub const fn new_uninitialized() -> Self {
        Self {
            lock: AtomicBool::new(false),
            inner: UnsafeCell::new(InnerHeap {
                base_va: 0,
                engine: FreeListHeap::new_uninitialized(),
            }),
        }
    }

    #[inline]
    fn with_lock<R>(&self, f: impl FnOnce(&mut InnerHeap) -> R) -> R {
        cpu::without_interrupts(|| {
            while self
                .lock
                .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                core::hint::spin_loop();
            }
            // SAFETY: Spinlock held exclusively with local IRQs masked.
            let result = f(unsafe { &mut *self.inner.get() });
            self.lock.store(false, Ordering::Release);
            result
        })
    }

    /// Initialize the global kernel heap over a mapped RW+NX virtual arena `[base_va, base_va + size)`.
    ///
    /// # Safety
    /// Caller must guarantee `[base_va, base_va + size)` is mapped RW+NX, uniquely owned by
    /// the heap allocator, and `base_va` is 4 KiB-aligned.
    pub unsafe fn init(&self, base_va: usize, size: usize) -> Result<(), HeapError> {
        self.with_lock(|inner| {
            inner.base_va = base_va;
            inner.engine.init(size)
        })
    }

    pub fn stats(&self) -> HeapStats {
        self.with_lock(|inner| inner.engine.stats())
    }
}

// SAFETY: `KernelGlobalAllocator` serializes all free-list mutations with an IRQ-safe spinlock
// over a uniquely owned RW+NX virtual arena, honoring `GlobalAlloc` alignment and non-overlap rules.
unsafe impl GlobalAlloc for KernelGlobalAllocator {
    /// Allocate a non-overlapping block satisfying `layout` from the guarded kernel heap.
    ///
    /// # Safety
    /// Follows `core::alloc::GlobalAlloc::alloc` contract (caller passes valid non-zero `layout`
    /// or tolerates a dangling aligned pointer for zero-sized layouts).
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() == 0 {
            return layout.align() as *mut u8;
        }
        self.with_lock(|inner| {
            if inner.base_va == 0 {
                return ptr::null_mut();
            }
            match inner.engine.allocate(layout.size(), layout.align()) {
                Ok((offset, _actual_size)) => (inner.base_va + offset) as *mut u8,
                Err(_) => ptr::null_mut(),
            }
        })
    }

    /// Return a previously allocated block to the guarded kernel heap free list.
    ///
    /// # Safety
    /// Follows `core::alloc::GlobalAlloc::dealloc` contract: `ptr` must have been returned by
    /// `alloc` with the same `layout` and not yet deallocated.
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if layout.size() == 0 || ptr.is_null() {
            return;
        }
        let addr = ptr as usize;
        self.with_lock(|inner| {
            if inner.base_va == 0 || addr < inner.base_va {
                return;
            }
            let offset = addr - inner.base_va;
            let _ = inner.engine.deallocate(offset, layout.size());
        });
    }
}

#[global_allocator]
pub static GLOBAL_HEAP: KernelGlobalAllocator = KernelGlobalAllocator::new_uninitialized();
