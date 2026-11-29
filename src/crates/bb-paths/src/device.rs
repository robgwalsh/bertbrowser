//! The root of a path on a phone or camera reached over MTP: `::mtp\<key>`. Spec: none (native only).
//!
//! **No Win32 file API can resolve one**: the leading `::` makes the first component a stream name of
//! an empty file name, which every call refuses before touching a disk. So a device path that leaks
//! into `Path::is_dir` answers "no" at once, and one that reaches `PathKey::canonicalize` is handled
//! here rather than by `GetFullPathNameW`, which would otherwise qualify it against the current
//! directory and make it look like a real folder there.

/// Every device path starts with this, lowercase as written; matched without regard to case.
pub const DEVICE_PREFIX: &str = "::mtp\\";

/// Whether `path` is on a device: one prefix check, touching nothing.
pub fn is_device_path(path: &str) -> bool {
    path.len() >= DEVICE_PREFIX.len()
        && path.as_bytes()[..DEVICE_PREFIX.len()].eq_ignore_ascii_case(DEVICE_PREFIX.as_bytes())
}

/// The length of `::mtp\<key>` (no trailing separator, like a UNC share), or None when `path` is
/// not a device path or names no device.
pub fn device_root_len(path: &str) -> Option<usize> {
    if !is_device_path(path) {
        return None;
    }
    let rest = &path[DEVICE_PREFIX.len()..];
    let key_len = rest.find(['\\', '/']).unwrap_or(rest.len());
    (key_len > 0).then_some(DEVICE_PREFIX.len() + key_len)
}
