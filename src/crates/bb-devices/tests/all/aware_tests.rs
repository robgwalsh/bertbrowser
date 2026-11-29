use std::sync::Arc;

use bb_base::FileTime;
use bb_base::attributes::DIRECTORY;
use bb_devices::fake::FakeDevices;
use bb_devices::{DeviceAwareFileSystemService, DevicePath, Devices};
use bb_files::fs::{FileSystemService, LocalFileSystem};

#[test]
fn a_device_folder_lists_as_entries_whose_paths_lead_back_to_the_device() {
    let source = Arc::new(FakeDevices::new());
    let device = source.add("Pixel 8", "pnp-1");
    let modified = FileTime::from_ymd_hms(2026, 11, 14, 18, 30, 12);
    device.put(
        "Internal shared storage/DCIM/Camera/PXL_1.jpg",
        b"jpeg",
        modified,
    );
    let devices = Arc::new(Devices::new(source));
    devices.devices();
    let fs = DeviceAwareFileSystemService::new(Arc::new(LocalFileSystem), devices);

    let root = DevicePath::device_root(device.key());
    let dcim = format!(r"{root}\Internal shared storage\DCIM");
    let entries = fs.list_directory(&dcim).unwrap();
    assert_eq!(1, entries.len());
    assert!(entries[0].is_directory);
    assert_eq!(
        -1, entries[0].size_bytes,
        "a folder's size is unknown, never 0"
    );
    assert_ne!(0, entries[0].attributes & DIRECTORY);
    assert_eq!(format!(r"{dcim}\Camera"), entries[0].full_path);

    let photos = fs.list_directory(&entries[0].full_path).unwrap();
    assert_eq!("PXL_1.jpg", photos[0].name);
    assert_eq!(4, photos[0].size_bytes);
    assert_eq!(modified, photos[0].modified_utc);
}

#[test]
fn an_ordinary_folder_goes_straight_to_the_disk() {
    let devices = Arc::new(Devices::new(Arc::new(FakeDevices::new())));
    let fs = DeviceAwareFileSystemService::new(Arc::new(LocalFileSystem), devices);
    let temp = std::env::temp_dir();
    assert!(fs.list_directory(&temp.to_string_lossy()).is_ok());
}
