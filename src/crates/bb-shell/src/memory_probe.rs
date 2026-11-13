//! Where this process's private bytes are: a walk of its own address space, for a measurement. Private
//! bytes is one number covering every allocator, the drawing stack and the stacks; the allocators' own
//! counters say only what is in use. This says what is committed and by whom.

use bb_benchmarking::PrivateBreakdown;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Memory::{
    GetProcessHeaps, HEAP_SUMMARY, HeapSummary, MEM_COMMIT, MEM_IMAGE, MEM_PRIVATE,
    MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD,
    PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
};

/// How many of the largest unowned reservations a reading lists.
const LARGEST: usize = 8;

/// One reservation (an `AllocationBase` and every region carved from it).
#[derive(Default)]
struct Reservation {
    size: usize,
    private_committed: usize,
    image_writable: usize,
    guarded: bool,
}

/// Reads the breakdown. `arena_probe` is the address of any live block of mimalloc's: its reservation's size
/// is the size of every arena (mimalloc reserves arenas of one size), which is how arenas are told from
/// everything else. `None` when the allocator is not mimalloc.
pub fn private_breakdown(arena_probe: Option<usize>) -> PrivateBreakdown {
    let reservations = walk();
    let arena_size = arena_probe.and_then(|probe| {
        reservations
            .iter()
            .find(|(base, r)| *base <= probe && probe < base + r.size)
            .map(|(_, r)| r.size)
            // Never a small reservation: a mistaken probe must not swallow ordinary allocations.
            .filter(|&size| size >= 64 << 20)
    });

    let (heaps_committed, heaps_allocated) = heaps();
    let mut b = PrivateBreakdown {
        heaps_committed_bytes: heaps_committed as i64,
        heaps_allocated_bytes: heaps_allocated as i64,
        ..PrivateBreakdown::default()
    };
    let mut unowned: Vec<usize> = Vec::new();
    for (_, r) in &reservations {
        b.committed_bytes += (r.private_committed + r.image_writable) as i64;
        b.image_writable_bytes += r.image_writable as i64;
        if r.private_committed == 0 {
            continue;
        }
        if Some(r.size) == arena_size {
            b.mimalloc_committed_bytes += r.private_committed as i64;
        } else if r.guarded {
            b.stacks_committed_bytes += r.private_committed as i64;
        } else {
            unowned.push(r.private_committed);
        }
    }
    // Heap segments are among the unowned reservations; HeapSummary knows their total but not where they
    // are, so they are taken out of the total rather than out of particular reservations.
    let unowned_total: usize = unowned.iter().sum();
    b.other_bytes = (unowned_total as i64 - b.heaps_committed_bytes).max(0);
    b.other_regions = unowned.len() as i64;
    unowned.sort_unstable_by(|a, b| b.cmp(a));
    b.other_largest_bytes = unowned.iter().take(LARGEST).map(|&n| n as i64).collect();
    b
}

/// Every reservation in the address space, keyed by its base, in address order.
fn walk() -> Vec<(usize, Reservation)> {
    let mut out: Vec<(usize, Reservation)> = Vec::new();
    let mut address: usize = 0;
    loop {
        // SAFETY: a zeroed out-struct of the size passed; VirtualQuery only writes it.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: any address may be queried; the answer describes the region holding it.
        let got = unsafe {
            VirtualQuery(
                address as *const _,
                &mut info,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if got == 0 || info.RegionSize == 0 {
            break;
        }
        let base = info.AllocationBase as usize;
        if base != 0 {
            if out.last().map(|(b, _)| *b) != Some(base) {
                out.push((base, Reservation::default()));
            }
            let r = &mut out.last_mut().expect("just pushed").1;
            r.size = (info.BaseAddress as usize + info.RegionSize) - base;
            if info.Protect & PAGE_GUARD != 0 {
                r.guarded = true;
            }
            if info.State == MEM_COMMIT {
                if info.Type == MEM_PRIVATE {
                    r.private_committed += info.RegionSize;
                } else if info.Type == MEM_IMAGE
                    && info.Protect
                        & (PAGE_READWRITE
                            | PAGE_WRITECOPY
                            | PAGE_EXECUTE_READWRITE
                            | PAGE_EXECUTE_WRITECOPY)
                        != 0
                {
                    r.image_writable += info.RegionSize;
                }
            }
        }
        match (info.BaseAddress as usize).checked_add(info.RegionSize) {
            Some(next) if next > address => address = next,
            _ => break,
        }
    }
    out
}

/// Committed and in-use bytes summed over every heap in the process.
fn heaps() -> (usize, usize) {
    let mut handles: Vec<HANDLE> = vec![std::ptr::null_mut(); 64];
    loop {
        // SAFETY: the buffer holds `handles.len()` handles.
        let n = unsafe { GetProcessHeaps(handles.len() as u32, handles.as_mut_ptr()) } as usize;
        if n <= handles.len() {
            handles.truncate(n);
            break;
        }
        handles = vec![std::ptr::null_mut(); n + 8];
    }
    let (mut committed, mut allocated) = (0, 0);
    for heap in handles {
        // SAFETY: a zeroed struct with its size set, as the call requires.
        let mut summary: HEAP_SUMMARY = unsafe { std::mem::zeroed() };
        summary.cb = std::mem::size_of::<HEAP_SUMMARY>() as u32;
        // SAFETY: `heap` is one of this process's heaps and `summary` is initialised.
        if unsafe { HeapSummary(heap, 0, &mut summary) } != 0 {
            committed += summary.cbCommitted;
            allocated += summary.cbAllocated;
        }
    }
    (committed, allocated)
}
