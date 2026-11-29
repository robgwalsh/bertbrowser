//! The phone's own thumbnails, kept on disk so a camera roll opened a second time draws at once.
//!
//! **A thumbnail is the device's, never a decoded photo**: `WPD_RESOURCE_THUMBNAIL` is a few
//! kilobytes the phone already made, where Explorer pulls down the whole picture. One file per object,
//! named by a hash of what identifies that picture: the device, the object's persistent id (stable
//! across sessions on Android), and its size and modified time, so an edited photo gets a new entry
//! rather than an old picture. What is in the file is whatever the device sent (usually JPEG); the
//! host's decoder goes by the bytes. The folder is capped, and the oldest entries go first.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::model::DeviceObject;

/// How many writes between trims: a trim lists the folder, which is cheap but not free.
const TRIM_EVERY: u32 = 64;

pub struct DeviceThumbCache {
    root: PathBuf,
    cap_bytes: u64,
    writes: AtomicU32,
}

impl DeviceThumbCache {
    /// The default cap: thousands of thumbnails, a rounding error beside the photos.
    pub const DEFAULT_CAP_BYTES: u64 = 256 << 20;

    pub fn new(root: impl Into<PathBuf>, cap_bytes: u64) -> DeviceThumbCache {
        DeviceThumbCache {
            root: root.into(),
            cap_bytes,
            writes: AtomicU32::new(0),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where this object's thumbnail is kept, whether or not it is there yet.
    pub fn file_for(&self, device_key: &str, object: &DeviceObject) -> PathBuf {
        let identity = if object.persistent_id.is_empty() {
            format!("{}\u{0}{}", object.id, object.name)
        } else {
            object.persistent_id.clone()
        };
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for b in device_key
            .bytes()
            .chain([0])
            .chain(identity.bytes())
            .chain([0])
            .chain(object.size.to_le_bytes())
            .chain(object.modified.0.to_le_bytes())
        {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.root
            .join(device_key)
            .join(format!("{hash:016x}.thumb"))
    }

    /// The kept thumbnail's file, if there is one.
    pub fn get(&self, device_key: &str, object: &DeviceObject) -> Option<PathBuf> {
        let file = self.file_for(device_key, object);
        file.is_file().then_some(file)
    }

    /// Keeps a thumbnail: written beside its name and renamed into it, so a reader never sees half.
    pub fn put(
        &self,
        device_key: &str,
        object: &DeviceObject,
        bytes: &[u8],
    ) -> io::Result<PathBuf> {
        let file = self.file_for(device_key, object);
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let partial = file.with_extension("partial");
        std::fs::write(&partial, bytes)?;
        std::fs::rename(&partial, &file)?;
        if self.writes.fetch_add(1, Ordering::Relaxed) % TRIM_EVERY == TRIM_EVERY - 1 {
            self.trim();
        }
        Ok(file)
    }

    /// Every thumbnail file with its size and when it was written.
    fn entries(&self) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
        let mut out = Vec::new();
        let Ok(devices) = std::fs::read_dir(&self.root) else {
            return out;
        };
        for device in devices.flatten() {
            let Ok(files) = std::fs::read_dir(device.path()) else {
                continue;
            };
            for f in files.flatten() {
                if let Ok(m) = f.metadata()
                    && m.is_file()
                {
                    out.push((
                        f.path(),
                        m.len(),
                        m.modified().unwrap_or(std::time::UNIX_EPOCH),
                    ));
                }
            }
        }
        out
    }

    /// Takes out the oldest thumbnails until the folder is under its cap.
    pub fn trim(&self) {
        let mut entries = self.entries();
        let mut total: u64 = entries.iter().map(|e| e.1).sum();
        if total <= self.cap_bytes {
            return;
        }
        entries.sort_by_key(|e| e.2);
        for (path, len, _) in entries {
            if total <= self.cap_bytes {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
            }
        }
    }

    /// How many bytes the kept thumbnails take.
    pub fn size(&self) -> u64 {
        self.entries().iter().map(|e| e.1).sum()
    }

    /// Removes every kept thumbnail.
    pub fn clear(&self) {
        for (path, _, _) in self.entries() {
            let _ = std::fs::remove_file(path);
        }
        if let Ok(devices) = std::fs::read_dir(&self.root) {
            for d in devices.flatten() {
                let _ = std::fs::remove_dir(d.path());
            }
        }
    }
}
