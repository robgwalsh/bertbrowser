//! A path on a phone or camera: `::mtp\<key>\<storage>\<folder>\...`.
//!
//! **The key is not the device's name.** It is a short hash of its Plug and Play id (which carries the
//! serial number), so it survives a replug and keeps two identical phones apart; the breadcrumb and
//! the tab title show the friendly name instead. Below the key, every segment is an object's *name*:
//! the session maps names to MTP object ids. `::mtp\<key>` alone is the device, whose children are its
//! storages ("Internal shared storage"). **No Win32 file API resolves one** (see `bb_paths::device`),
//! and like an archive path it must never reach a `PathKey`-keyed table.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DevicePath {
    /// `5a241jea`, from [`DevicePath::key_for`].
    pub key: String,
    /// The names below the device, outermost first: the storage, then folders. Empty for the device.
    pub segments: Vec<String>,
}

impl DevicePath {
    pub fn new(key: &str, segments: Vec<String>) -> DevicePath {
        DevicePath {
            key: key.to_string(),
            segments,
        }
    }

    /// The device's own path, `::mtp\<key>`.
    pub fn device_root(key: &str) -> String {
        format!("{}{key}", bb_paths::DEVICE_PREFIX)
    }

    /// The key a device with this Plug and Play id gets: FNV-1a over the id, case-folded, as eight
    /// hex digits. Stable across runs and replugs; two phones of one model differ by serial.
    pub fn key_for(pnp_id: &str) -> String {
        let mut hash: u32 = 0x811c_9dc5;
        for b in pnp_id.to_ascii_lowercase().bytes() {
            hash ^= u32::from(b);
            hash = hash.wrapping_mul(0x0100_0193);
        }
        format!("{hash:08x}")
    }

    /// Splits a device path, or None when it is not one, names no device, or holds a segment that
    /// could be read as something else (`.`, `..`, a control character, a wildcard).
    pub fn parse(path: &str) -> Option<DevicePath> {
        let root = bb_paths::device_root_len(path)?;
        if !Self::is_acceptable(path) {
            return None;
        }
        // Keys are lowercase hex; a path that was case-folded on the way (a `PathKey`) still finds its device.
        let key = path[bb_paths::DEVICE_PREFIX.len()..root].to_ascii_lowercase();
        let key = key.as_str();
        let segments = path[root..]
            .split(['\\', '/'])
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        Some(DevicePath::new(key, segments))
    }

    /// Whether `path` is a well-formed device path: the device test for what
    /// `NavigationRequest::is_acceptable_path` asks of a disk path.
    pub fn is_acceptable(path: &str) -> bool {
        if bb_paths::device_root_len(path).is_none()
            || path.chars().count() > crate::cli::NavigationRequest::MAX_PATH_LENGTH
        {
            return false;
        }
        if path
            .chars()
            .any(|c| c.is_control() || matches!(c, '*' | '?' | '|' | '<' | '>' | '"'))
        {
            return false;
        }
        let root = bb_paths::device_root_len(path).unwrap_or(0);
        !path[root..]
            .split(['\\', '/'])
            .any(|s| s == "." || s == ".." || s.contains(':'))
    }

    /// The device itself, rather than a storage or folder on it.
    pub fn is_device(&self) -> bool {
        self.segments.is_empty()
    }

    /// The containing folder, the storage's device, or None at the device.
    pub fn parent(&self) -> Option<DevicePath> {
        if self.is_device() {
            return None;
        }
        let mut segments = self.segments.clone();
        segments.pop();
        Some(DevicePath::new(&self.key, segments))
    }

    /// The last segment: the object's own name. Empty for the device.
    pub fn name(&self) -> &str {
        self.segments.last().map(String::as_str).unwrap_or("")
    }

    /// A child of this folder.
    pub fn join(&self, name: &str) -> DevicePath {
        let mut segments = self.segments.clone();
        segments.push(name.to_string());
        DevicePath::new(&self.key, segments)
    }
}

impl fmt::Display for DevicePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(bb_paths::DEVICE_PREFIX)?;
        f.write_str(&self.key)?;
        for s in &self.segments {
            f.write_str("\\")?;
            f.write_str(s)?;
        }
        Ok(())
    }
}
