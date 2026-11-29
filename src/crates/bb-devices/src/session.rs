//! The seams: which devices there are, and one device's objects by id.

use std::io;
use std::sync::Arc;

use bb_base::FileTime;
use bb_base::cancel::CancelToken;

use crate::model::{DeviceInfo, DeviceObject};

/// One open device. Every call blocks; the real one serialises them onto threads that own its COM
/// connections and gives up on a device that stops answering. Ids are the session's own.
pub trait DeviceSession: Send + Sync {
    /// The storages ("Internal shared storage", an SD card), as folders: the device's children.
    /// Empty when the device is locked or not in file-transfer mode.
    fn storages(&self) -> io::Result<Vec<DeviceObject>>;

    /// A folder's or storage's direct children, read in one go.
    fn children(&self, parent_id: &str, cancel: &CancelToken) -> io::Result<Vec<DeviceObject>>;

    /// Streams a file's bytes to `sink`, at most `limit` of them when given; returns how many went.
    /// `sink` failing stops the read with its error.
    fn read(
        &self,
        id: &str,
        limit: Option<u64>,
        sink: &mut dyn FnMut(&[u8]) -> io::Result<()>,
        cancel: &CancelToken,
    ) -> io::Result<u64>;

    /// The device's own thumbnail (usually a small JPEG), or None when it keeps none for this object.
    fn thumbnail(&self, id: &str) -> io::Result<Option<Vec<u8>>>;

    /// Makes a folder; the new object.
    fn create_folder(&self, parent_id: &str, name: &str) -> io::Result<DeviceObject>;

    /// Writes a new file of `size` bytes from `source`. `progress` hears the running total and stops
    /// the upload by returning false. **A failed or stopped upload leaves no object behind.**
    #[allow(clippy::too_many_arguments)]
    fn upload(
        &self,
        parent_id: &str,
        name: &str,
        size: u64,
        modified: FileTime,
        source: &mut dyn io::Read,
        progress: &mut dyn FnMut(u64) -> bool,
        cancel: &CancelToken,
    ) -> io::Result<DeviceObject>;

    /// Deletes an object for good (a device has no Recycle Bin). A folder goes with its contents.
    fn delete(&self, id: &str) -> io::Result<()>;

    /// Renames an object in place.
    fn rename(&self, id: &str, new_name: &str) -> io::Result<()>;

    /// Moves an object to another folder on the same device. `Unsupported` from a device that cannot,
    /// and the caller copies and deletes instead.
    fn move_to(&self, id: &str, new_parent_id: &str) -> io::Result<()> {
        let _ = (id, new_parent_id);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// Which devices are connected, and a session for one.
pub trait DeviceSource: Send + Sync {
    /// The connected devices. Blocks, but never for long: the real one gives up on a device that
    /// takes more than a few seconds to say its name.
    fn devices(&self) -> Vec<DeviceInfo>;

    /// A session for the device with this key, opened on first use and kept until [`forget`].
    /// `DeviceGoneError` when there is no such device.
    ///
    /// [`forget`]: DeviceSource::forget
    fn session(&self, key: &str) -> io::Result<Arc<dyn DeviceSession>>;

    /// Drops a device's session: it was unplugged, or stopped answering.
    fn forget(&self, key: &str);

    /// Who to tell, with the device's key, when a device says something on it was added, removed or
    /// changed (a photo just taken). Called on whatever thread the device reports on; it must only
    /// note the fact. A source whose devices say nothing ignores it.
    fn on_change(&self, _listener: ChangeListener) {}
}

/// Told the key of a device whose contents changed.
pub type ChangeListener = Arc<dyn Fn(&str) + Send + Sync>;

/// No devices at all.
pub struct NoDevices;

impl DeviceSource for NoDevices {
    fn devices(&self) -> Vec<DeviceInfo> {
        Vec::new()
    }

    fn session(&self, key: &str) -> io::Result<Arc<dyn DeviceSession>> {
        Err(crate::DeviceGoneError::error(
            key,
            "That device is not connected.",
        ))
    }

    fn forget(&self, _key: &str) {}
}
