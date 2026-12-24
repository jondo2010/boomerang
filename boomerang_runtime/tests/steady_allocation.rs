//! Measures actual public transitions after setup in one isolated test process.
pub use boomerang_runtime::{error, execution, sched, storage, time};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
mod support;
/// Test allocator that counts calls only inside runtime measurement intervals.
struct CountingAllocator;
/// Allocation counters observe calls only while this flag is set.
static ENABLED: AtomicBool = AtomicBool::new(false);
/// Number of measured allocation and zeroed-allocation calls.
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
/// Number of measured reallocation calls.
static REALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
/// Process allocator that forwards calls and conditionally counts them.
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;
unsafe impl GlobalAlloc for CountingAllocator {
    /// Counts measured allocation calls before forwarding the valid layout to the system allocator.
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ENABLED.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: The caller supplies the GlobalAlloc layout contract.
        unsafe { System.alloc(layout) }
    }
    /// Counts measured zeroed-allocation calls before forwarding the valid layout to the system allocator.
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if ENABLED.load(Ordering::Relaxed) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: The caller supplies the GlobalAlloc layout contract.
        unsafe { System.alloc_zeroed(layout) }
    }
    /// Counts measured reallocation calls before forwarding the owned allocation and new size.
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if ENABLED.load(Ordering::Relaxed) {
            REALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: The caller owns the allocation and supplies its original layout.
        unsafe { System.realloc(pointer, layout, size) }
    }
    /// Forwards allocation release without counting it as allocation or reallocation.
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: The caller owns the allocation and supplies its original layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}
/// Measurement owner that counts actual bounded runtime operations.
struct Meter {
    /// Number of actual runtime operations executed inside measurement intervals.
    operations: usize,
}
impl support::Meter for Meter {
    /// Enables allocation counting only during the actual runtime operation and counts that operation.
    fn measure<R>(&mut self, operation: impl FnOnce() -> R) -> R {
        /// Restores allocation-counter isolation when a measured operation returns or unwinds.
        struct Guard;
        impl Drop for Guard {
            /// Disables allocation counting after normal return or unwinding.
            fn drop(&mut self) {
                ENABLED.store(false, Ordering::SeqCst);
            }
        }
        self.operations += 1;
        ENABLED.store(true, Ordering::SeqCst);
        let guard = Guard;
        let result = operation();
        drop(guard);
        result
    }
}
/// Verifies that steady operations do not allocate.
#[test]
fn steady_operations_do_not_allocate() {
    let mut meter = Meter { operations: 0 };
    support::warmed_root_actions(&mut meter);
    support::startup_timer_trace(&mut meter);
    support::batch_trace(&mut meter);
    support::move_only_admission(&mut meter);
    support::routes::admission_and_leases(&mut meter);
    support::modal_reset(&mut meter);
    #[cfg(feature = "deferred-effects")]
    support::deferred_scopes(&mut meter);
    assert!(meter.operations > 100);
    assert_eq!(ALLOCATIONS.load(Ordering::SeqCst), 0);
    assert_eq!(REALLOCATIONS.load(Ordering::SeqCst), 0);
    println!(
        "Measured {} operations: 0 allocations, 0 reallocations",
        meter.operations
    );
}
