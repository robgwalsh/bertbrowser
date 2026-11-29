//! What a device and the objects on it look like to the rest of the app.

use std::fmt;
use std::io;

use bb_base::FileTime;

/// A connected device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// `DevicePath::key_for(pnp_id)`: what its paths are rooted at.
    pub key: String,
    /// The Plug and Play id WPD opens it by (`\\?\usb#vid_18d1&pid_4ee1#...`).
    pub pnp_id: String,
    /// "Pixel 10a".
    pub name: String,
}

/// One object on a device: a storage, a folder or a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceObject {
    /// The id this session knows it by. Valid for the session only.
    pub id: String,
    /// Stable across sessions where the device keeps one (Android does); what the thumbnail cache
    /// keys on. Empty when the device has none.
    pub persistent_id: String,
    /// The name as listed: the file name, or a storage's description. Unique within its folder
    /// (`Devices` numbers a second object of the same name).
    pub name: String,
    pub is_folder: bool,
    /// Bytes, or -1 when unknown (always for a folder: a device never says).
    pub size: i64,
    pub modified: FileTime,
}

impl DeviceObject {
    pub fn folder(id: &str, name: &str) -> DeviceObject {
        DeviceObject {
            id: id.to_string(),
            persistent_id: String::new(),
            name: name.to_string(),
            is_folder: true,
            size: -1,
            modified: FileTime::UNKNOWN,
        }
    }
}

/// The device is no longer there (unplugged, locked, switched to charging only) or stopped answering.
/// Carried inside an `io::Error` so every caller that handles one keeps working; the one that must
/// tell this case apart (the tab's banner) asks [`DeviceGoneError::in_error`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceGoneError {
    pub key: String,
    pub message: String,
}

impl DeviceGoneError {
    pub fn error(key: &str, message: impl Into<String>) -> io::Error {
        io::Error::new(
            io::ErrorKind::NotConnected,
            DeviceGoneError {
                key: key.to_string(),
                message: message.into(),
            },
        )
    }

    pub fn in_error(error: &io::Error) -> Option<&DeviceGoneError> {
        error.get_ref()?.downcast_ref::<DeviceGoneError>()
    }
}

impl fmt::Display for DeviceGoneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DeviceGoneError {}
