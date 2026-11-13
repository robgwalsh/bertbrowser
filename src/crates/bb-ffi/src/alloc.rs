//! The global allocator and the byte count behind `bb_allocator_*`.

use super::*;
use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

// The process heap is slow for the many small allocations parsing, planning and listing make:
// measured at twice the time of mimalloc across the Tier A suite. Everything Rust allocates is
// freed by Rust (`bb_str_free`, `bb_event_free`), so the C++ side never sees which heap it is.
#[global_allocator]
pub(crate) static ALLOCATOR: CountedMimalloc = CountedMimalloc;

pub(crate) static COUNTING: AtomicBool = AtomicBool::new(false);
pub(crate) static HELD: AtomicI64 = AtomicI64::new(0);

/// mimalloc, and when a measurement has asked, the bytes Rust holds. mimalloc cannot say: its counters want a
/// stats build, and on Windows `mi_process_info`'s "commit" is the whole process's private bytes. Off, this is
/// one relaxed load per call.
pub(crate) struct CountedMimalloc;

pub(crate) fn note_held(bytes: i64) {
    if COUNTING.load(Ordering::Relaxed) {
        HELD.fetch_add(bytes, Ordering::Relaxed);
    }
}

// SAFETY: every call goes straight to mimalloc; the count beside it touches nothing it allocates.
unsafe impl GlobalAlloc for CountedMimalloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller of `alloc` upholds `GlobalAlloc`'s contract, which mimalloc shares.
        let block = unsafe { mimalloc::MiMalloc.alloc(layout) };
        if !block.is_null() {
            note_held(layout.size() as i64);
        }
        block
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller of `alloc_zeroed` upholds `GlobalAlloc`'s contract, which mimalloc shares.
        let block = unsafe { mimalloc::MiMalloc.alloc_zeroed(layout) };
        if !block.is_null() {
            note_held(layout.size() as i64);
        }
        block
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // SAFETY: the caller of `dealloc` upholds `GlobalAlloc`'s contract, which mimalloc shares.
        unsafe { mimalloc::MiMalloc.dealloc(block, layout) };
        note_held(-(layout.size() as i64));
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller of `realloc` upholds `GlobalAlloc`'s contract, which mimalloc shares.
        let moved = unsafe { mimalloc::MiMalloc.realloc(block, layout, new_size) };
        if !moved.is_null() {
            note_held(new_size as i64 - layout.size() as i64);
        }
        moved
    }
}

/// `mi_option_arena_reserve` in mimalloc v3's `mi_option_t` (the sys crate names only v2's options).
const MI_OPTION_ARENA_RESERVE: libmimalloc_sys::mi_option_t = 23;

/// Sets mimalloc's options. Must run before Rust's first allocation, since the first arena is reserved by it:
/// the first thing `bb_startup` (the app) and `bb_allocator_start_counting` (the harness) do.
///
/// Arenas of 64 MiB rather than the default 1 GiB: an arena's bookkeeping is committed in proportion to its
/// size, and Rust here holds a few MB, so the default's ~2 MB of it was a fixed cost in every reading (Tier
/// B: 33.3 -> 31.8 MB private at idle). A process that holds more reserves another arena.
pub(crate) fn configure_allocator() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: sets a process-wide option; takes no pointers. Value in KiB.
        unsafe { libmimalloc_sys::mi_option_set(MI_OPTION_ARENA_RESERVE, 64 * 1024) };
    });
}

pub(crate) fn start_counting_allocations() {
    configure_allocator();
    COUNTING.store(true, Ordering::Relaxed);
}

/// The bytes Rust holds, since counting started. `collect` has mimalloc hand back what it can first, which
/// leaves this number alone and is for the process's private bytes read after it. mimalloc collects one
/// thread's heap at a time, so the workers are asked to collect their own before this thread does: blocks
/// the UI thread freed from a listing a worker built go back only when that worker collects.
pub(crate) fn allocator_held(collect: bool) -> i64 {
    if collect {
        bb_app::tidy_all(std::time::Duration::from_secs(5));
        collect_this_thread(true);
    }
    HELD.load(Ordering::Relaxed)
}

/// Has mimalloc hand back what this thread's heap holds free; `force` also purges what it would keep a while.
pub(crate) fn collect_this_thread(force: bool) {
    // SAFETY: takes nothing and may be called at any time.
    unsafe { libmimalloc_sys::mi_collect(force) };
}

/// The address of a block of mimalloc's, to tell its arenas apart in a walk of the address space. The block
/// is freed again; the arena it came from stays.
pub(crate) fn arena_probe() -> usize {
    let block = Box::new(0u64);
    std::hint::black_box(&*block) as *const u64 as usize
}

/// Where the process's private bytes are, as JSON (`PrivateBreakdown`). For a measurement: it walks the
/// whole address space. Call it after `bb_allocator_held(true)`.
#[unsafe(no_mangle)]
pub extern "C" fn bb_memory_breakdown_json(out_json: *mut BbOwnedStr) -> BbStatus {
    guard(|| {
        let breakdown = bb_shell::memory_probe::private_breakdown(Some(arena_probe()));
        put(
            out_json,
            &serde_json::to_string(&breakdown).map_err(|e| e.to_string())?,
        )
    })
}

/// Starts counting the bytes Rust holds, for a measured run. First thing in `main`, since what was allocated
/// before it is not counted and its later free would be.
#[unsafe(no_mangle)]
pub extern "C" fn bb_allocator_start_counting() {
    start_counting_allocations();
}

/// The bytes Rust holds, after mimalloc has handed back what it can when `collect`. Zero unless
/// `bb_allocator_start_counting` was called.
#[unsafe(no_mangle)]
pub extern "C" fn bb_allocator_held(collect: bool) -> i64 {
    guard_value(0, || allocator_held(collect))
}
