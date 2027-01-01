use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// Run `f` and check that it never holds more than `limit` bytes of heap memory on this thread.
#[track_caller]
pub fn check_peak_memory<T>(limit: usize, f: impl FnOnce() -> T) -> T {
    let start = CURRENT.get();
    PEAK.set(start);

    let result = f();
    let peak = PEAK.get() - start;

    assert!(
        peak <= limit as isize,
        "peak memory of {peak} bytes is above the limit of {limit} bytes"
    );

    result
}

thread_local! {
    // Signed, as a thread can free memory that another one allocated.
    static CURRENT: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

struct CountingAllocator;

// SAFETY: All calls are forwarded to the system allocator, and the counters don't allocate.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        add(layout.size());

        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        add(layout.size());

        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        remove(layout.size());

        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // Both blocks exist while the data is copied.
        add(new_size);
        remove(layout.size());

        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

fn add(bytes: usize) {
    let current = CURRENT.get() + bytes as isize;
    CURRENT.set(current);
    PEAK.set(PEAK.get().max(current));
}

fn remove(bytes: usize) {
    CURRENT.set(CURRENT.get() - bytes as isize);
}

#[cfg(test)]
mod tests {
    use super::check_peak_memory;

    #[test]
    fn freed_memory_counts_towards_the_peak() {
        let freed = || drop(vec![0_u8; 600]);

        check_peak_memory(600, freed);
        assert!(std::panic::catch_unwind(|| check_peak_memory(599, freed)).is_err());
    }

    #[test]
    fn only_memory_held_at_once_counts() {
        check_peak_memory(600, || {
            for _ in 0..10 {
                drop(vec![0_u8; 600]);
            }
        });
    }

    #[test]
    fn earlier_allocations_do_not_count() {
        let _before = vec![0_u8; 10_000];

        check_peak_memory(600, || vec![0_u8; 600]);
    }
}
