//! The path syntax of a phone or camera reached over MTP (`::mtp\<key>\<storage>\...`), which the
//! crates that refuse such paths need without needing a device. Native only.

mod device_path;

pub use bb_paths::is_device_path;
pub use device_path::DevicePath;
