use std::sync::Arc;

use bb_base::FileTime;
use bb_base::cancel::CancelToken;
use bb_devices::fake::{FakeDevice, FakeDevices};
use bb_devices::{DeviceGoneError, DevicePath, Devices};

fn phone() -> (Arc<FakeDevices>, Arc<FakeDevice>, Devices) {
    let source = Arc::new(FakeDevices::new());
    let device = source.add("Pixel 8", r"\\?\usb#vid_18d1&pid_4ee1#canned#{6ac27878}");
    let devices = Devices::new(source.clone());
    devices.devices();
    (source, device, devices)
}

fn path(device: &FakeDevice, rest: &str) -> DevicePath {
    DevicePath::parse(&format!(
        "{}\\{rest}",
        DevicePath::device_root(device.key())
    ))
    .unwrap()
}

#[test]
fn the_device_lists_its_storages_and_a_storage_its_folders() {
    let (_, device, devices) = phone();
    device.put(
        "Internal shared storage/DCIM/Camera/a.jpg",
        b"aa",
        FileTime::UNKNOWN,
    );
    device.mkdirs("Internal shared storage/Download");

    let root = DevicePath::new(device.key(), Vec::new());
    let storages = devices.list(&root, &CancelToken::none()).unwrap();
    assert_eq!(vec!["Internal shared storage"], names(&storages));

    let storage = path(&device, "Internal shared storage");
    let folders = devices.list(&storage, &CancelToken::none()).unwrap();
    assert_eq!(vec!["DCIM", "Download"], names(&folders));
    assert!(folders.iter().all(|f| f.is_folder && f.size == -1));
}

#[test]
fn a_walk_reads_each_level_once_and_then_answers_from_what_it_read() {
    let (_, device, devices) = phone();
    device.put(
        "Internal shared storage/DCIM/Camera/a.jpg",
        b"aa",
        FileTime::UNKNOWN,
    );
    let file = path(&device, r"Internal shared storage\DCIM\Camera\a.jpg");

    let (_, object) = devices.resolve(&file, &CancelToken::none()).unwrap();
    assert_eq!("a.jpg", object.name);
    assert_eq!(2, object.size);
    let first = device.calls.lock().unwrap().len();

    devices.resolve(&file, &CancelToken::none()).unwrap();
    assert_eq!(
        first,
        device.calls.lock().unwrap().len(),
        "the second walk asked the device again"
    );
}

#[test]
fn a_name_the_cache_does_not_know_is_read_again_before_it_is_called_missing() {
    let (_, device, devices) = phone();
    device.mkdirs("Internal shared storage/DCIM");
    let dcim = path(&device, r"Internal shared storage\DCIM");
    devices.list(&dcim, &CancelToken::none()).unwrap();

    device.put(
        "Internal shared storage/DCIM/new.jpg",
        b"n",
        FileTime::UNKNOWN,
    );
    let (_, object) = devices
        .resolve(&dcim.join("new.jpg"), &CancelToken::none())
        .unwrap();
    assert_eq!("new.jpg", object.name);

    let missing = devices.resolve(&dcim.join("gone.jpg"), &CancelToken::none());
    assert_eq!(
        Some(std::io::ErrorKind::NotFound),
        missing.err().map(|e| e.kind())
    );
}

#[test]
fn a_typed_path_finds_its_object_whatever_the_case() {
    let (_, device, devices) = phone();
    device.put(
        "Internal shared storage/DCIM/A.JPG",
        b"a",
        FileTime::UNKNOWN,
    );
    let typed = path(&device, r"internal shared storage\dcim\a.jpg");
    let (_, object) = devices.resolve(&typed, &CancelToken::none()).unwrap();
    assert_eq!("A.JPG", object.name);
}

#[test]
fn two_objects_of_one_name_are_listed_apart_and_each_is_reachable() {
    let (_, device, devices) = phone();
    let first = device.put(
        "Internal shared storage/DCIM/IMG.JPG",
        b"1",
        FileTime::UNKNOWN,
    );
    // A second object of the same name, as a camera may keep.
    let second = device.put(
        "Internal shared storage/DCIM/IMG.JPG",
        b"22",
        FileTime::UNKNOWN,
    );
    assert_ne!(first, second);

    let folder = path(&device, r"Internal shared storage\DCIM");
    let listed = devices.list(&folder, &CancelToken::none()).unwrap();
    assert_eq!(vec!["IMG.JPG", "IMG (2).JPG"], names(&listed));
    let (_, again) = devices
        .resolve(&folder.join("IMG (2).JPG"), &CancelToken::none())
        .unwrap();
    assert_eq!(second, again.id);
}

#[test]
fn an_unplugged_device_is_gone_and_its_listings_are_forgotten() {
    let (source, device, devices) = phone();
    device.mkdirs("Internal shared storage/DCIM");
    let dcim = path(&device, r"Internal shared storage\DCIM");
    devices.list(&dcim, &CancelToken::none()).unwrap();

    source.unplug(device.key());
    let error = devices.list(&dcim, &CancelToken::none()).unwrap_err();
    assert!(DeviceGoneError::in_error(&error).is_some(), "{error}");
    assert!(devices.devices().is_empty());
    assert_eq!(None, devices.name_of(device.key()));
}

#[test]
fn a_file_is_not_a_folder_to_list() {
    let (_, device, devices) = phone();
    device.put("Internal shared storage/a.txt", b"a", FileTime::UNKNOWN);
    let error = devices
        .list(
            &path(&device, r"Internal shared storage\a.txt"),
            &CancelToken::none(),
        )
        .unwrap_err();
    assert_eq!(std::io::ErrorKind::NotADirectory, error.kind());
}

fn names(listing: &[bb_devices::DeviceObject]) -> Vec<&str> {
    listing.iter().map(|o| o.name.as_str()).collect()
}
