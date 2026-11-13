//! Explorer-style "logical" string comparison (file2 < file10), through `StrCmpLogicalW` so the
//! order matches what the user sees everywhere else on the machine.
//! Spec: src/BertBrowser.App/Interop/NaturalSort.cs.

use std::cell::RefCell;
use std::cmp::Ordering;

use windows_sys::Win32::UI::Shell::StrCmpLogicalW;

thread_local! {
    /// The two NUL-terminated buffers a comparison encodes into. A sort calls this n log n times,
    /// and two fresh vectors per call were most of what sorting 10,000 rows by name cost.
    static BUFFERS: RefCell<(Vec<u16>, Vec<u16>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

/// Compares two names the way Explorer sorts them.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    BUFFERS.with(|cell| match cell.try_borrow_mut() {
        Ok(mut buffers) => {
            let (wa, wb) = &mut *buffers;
            fill(wa, a);
            fill(wb, b);
            compare(wa, wb)
        }
        // Only reachable if a comparison ever re-entered itself; never worth failing over.
        Err(_) => compare(&crate::wide(a), &crate::wide(b)),
    })
}

/// `natural_cmp` over names already encoded: each NUL-terminated UTF-16 (a sort encodes every name once).
pub fn natural_cmp_wide(a: &[u16], b: &[u16]) -> Ordering {
    debug_assert!(a.contains(&0) && b.contains(&0), "NUL-terminated");
    compare(a, b)
}

/// Appends `name`'s sort key: bytes that, compared as bytes, order names as `natural_cmp` does. Windows makes it
/// (`LCMapStringEx`, the user's locale, case ignored, digits as numbers: the flags `StrCmpLogicalW` compares
/// with), so a sort pays for the locale's rules once per name instead of once per comparison.
/// `natural_sort_keys_agree_with_natural_cmp` holds the two together. False when Windows would not make one.
pub fn natural_sort_key(name: &[u16], out: &mut Vec<u8>) -> bool {
    use windows_sys::Win32::Globalization::{
        LCMAP_SORTKEY, LCMapStringEx, NORM_IGNORECASE, SORT_DIGITSASNUMBERS,
    };
    const FLAGS: u32 = LCMAP_SORTKEY | NORM_IGNORECASE | SORT_DIGITSASNUMBERS;
    if name.is_empty() {
        return true; // no key at all, which sorts before every other, as "" does
    }
    let len = name.len() as i32;
    let start = out.len();
    // A key is rarely more than a few bytes per character; asked for the size only when that is short.
    let mut room = name.len() * 6 + 16;
    for _ in 0..2 {
        out.resize(start + room, 0);
        // SAFETY: `name` holds `len` units; the destination has `room` bytes (counted in bytes for a sort key).
        let written = unsafe {
            LCMapStringEx(
                std::ptr::null(),
                FLAGS,
                name.as_ptr(),
                len,
                out[start..].as_mut_ptr().cast(),
                room as i32,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        };
        if written > 0 {
            out.truncate(start + written as usize);
            return true;
        }
        // SAFETY: the same arguments, asking only for the size.
        let needed = unsafe {
            LCMapStringEx(
                std::ptr::null(),
                FLAGS,
                name.as_ptr(),
                len,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        };
        if needed <= 0 {
            break;
        }
        room = needed as usize;
    }
    out.truncate(start);
    false
}

fn fill(buffer: &mut Vec<u16>, s: &str) {
    buffer.clear();
    buffer.extend(s.encode_utf16());
    buffer.push(0);
}

fn compare(a: &[u16], b: &[u16]) -> Ordering {
    // SAFETY: both are NUL-terminated UTF-16 buffers that outlive the call.
    let r = unsafe { StrCmpLogicalW(a.as_ptr(), b.as_ptr()) };
    r.cmp(&0)
}
