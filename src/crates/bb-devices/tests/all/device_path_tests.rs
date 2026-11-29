use bb_devices::DevicePath;

#[test]
fn a_path_splits_into_its_key_and_names() {
    let p = DevicePath::parse(r"::mtp\5a241jea\Internal shared storage\DCIM\Camera").unwrap();
    assert_eq!("5a241jea", p.key);
    assert_eq!(
        vec!["Internal shared storage", "DCIM", "Camera"],
        p.segments
    );
    assert_eq!(
        r"::mtp\5a241jea\Internal shared storage\DCIM\Camera",
        p.to_string()
    );
}

#[test]
fn a_case_folded_path_still_names_its_device() {
    let folded = DevicePath::parse(r"::MTP\5A241JEA\INTERNAL SHARED STORAGE").unwrap();
    assert_eq!("5a241jea", folded.key);
}

#[test]
fn the_device_alone_has_no_names_and_no_parent() {
    let p = DevicePath::parse(r"::mtp\5a241jea\").unwrap();
    assert!(p.is_device());
    assert_eq!(None, p.parent());
    assert_eq!(r"::mtp\5a241jea", p.to_string());
}

#[test]
fn a_storage_s_parent_is_the_device_and_a_folder_s_is_its_folder() {
    let storage = DevicePath::parse(r"::mtp\k\Internal shared storage").unwrap();
    assert_eq!(r"::mtp\k", storage.parent().unwrap().to_string());
    let camera = DevicePath::parse(r"::mtp\k\Internal shared storage\DCIM\Camera").unwrap();
    assert_eq!(
        r"::mtp\k\Internal shared storage\DCIM",
        camera.parent().unwrap().to_string()
    );
}

#[test]
fn anything_that_could_climb_out_or_be_read_as_something_else_is_refused() {
    for bad in [
        r"::mtp\k\Internal\..\..\x",
        r"::mtp\k\.\x",
        r"::mtp\k\a*b",
        r"::mtp\k\a:b",
        "::mtp\\k\\a\u{1}b",
        r"::mtp\",
        r"C:\x",
    ] {
        assert!(DevicePath::parse(bad).is_none(), "{bad:?}");
    }
}

#[test]
fn a_key_is_stable_and_tells_two_phones_of_one_model_apart() {
    let a = DevicePath::key_for(
        r"\\?\usb#vid_18d1&pid_4ee1#5A241JEA313830#{6ac27878-a6fa-4155-ba85-f98f491d4f33}",
    );
    let a_again = DevicePath::key_for(
        r"\\?\USB#VID_18D1&PID_4EE1#5a241jea313830#{6AC27878-A6FA-4155-BA85-F98F491D4F33}",
    );
    let b = DevicePath::key_for(
        r"\\?\usb#vid_18d1&pid_4ee1#5A241JEA999999#{6ac27878-a6fa-4155-ba85-f98f491d4f33}",
    );
    assert_eq!(a, a_again);
    assert_ne!(a, b);
    assert_eq!(8, a.len());
}
