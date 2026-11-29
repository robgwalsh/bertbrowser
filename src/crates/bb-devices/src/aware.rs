//! Makes a device look like a folder to everything that lists directories: a decorator over the
//! file-system service below it, as `ArchiveAwareFileSystemService` is. **An ordinary path never
//! reaches the device code**: one prefix check, and it goes straight through.

use std::io;
use std::sync::Arc;

use bb_base::attributes::{DIRECTORY, NORMAL};
use bb_base::cancel::CancelToken;
use bb_base::devices::DevicePath;
use bb_files::fs::{DriveInfo, FileSystemService, SubdirectoryPresence};
use bb_files::models::FileEntry;

use crate::browser::Devices;
use crate::model::DeviceObject;

pub struct DeviceAwareFileSystemService {
    inner: Arc<dyn FileSystemService>,
    devices: Arc<Devices>,
}

impl DeviceAwareFileSystemService {
    pub fn new(inner: Arc<dyn FileSystemService>, devices: Arc<Devices>) -> Self {
        DeviceAwareFileSystemService { inner, devices }
    }

    pub fn devices(&self) -> &Arc<Devices> {
        &self.devices
    }

    /// One object as a listing row. A folder's size stays unknown (-1), which renders blank: a
    /// device never says how big a folder is, and nothing here may guess.
    pub fn to_entry(folder: &DevicePath, object: &DeviceObject) -> FileEntry {
        FileEntry::new(
            &object.name,
            &folder.join(&object.name).to_string(),
            object.is_folder,
            if object.is_folder { -1 } else { object.size },
            object.modified,
            if object.is_folder { DIRECTORY } else { NORMAL },
        )
    }
}

impl FileSystemService for DeviceAwareFileSystemService {
    fn list_directory(&self, path: &str) -> io::Result<Vec<FileEntry>> {
        if !bb_paths::is_device_path(path) {
            return self.inner.list_directory(path);
        }
        let folder = DevicePath::parse(path).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Not a device path: {path}"),
            )
        })?;
        let listing = self.devices.list(&folder, &CancelToken::none())?;
        Ok(listing.iter().map(|o| Self::to_entry(&folder, o)).collect())
    }

    /// A device folder is assumed to have subfolders: asking would cost a listing of each one, and
    /// an expander that turns out to open onto nothing is cheaper than a stalled tree.
    fn probe_subdirectories(&self, path: &str) -> SubdirectoryPresence {
        if bb_paths::is_device_path(path) {
            return SubdirectoryPresence {
                any: true,
                any_visible: true,
            };
        }
        self.inner.probe_subdirectories(path)
    }

    fn drives(&self) -> Vec<DriveInfo> {
        self.inner.drives()
    }
}
