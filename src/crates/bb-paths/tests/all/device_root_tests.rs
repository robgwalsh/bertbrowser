// Native only: the `::mtp\<key>` root of a path on a phone or camera.
use std::time::{Duration, Instant};

use bb_paths::{PathKey, device_root_len, is_device_path, root_len};

#[test]
fn a_device_path_is_recognised_by_its_prefix_alone() {
    assert!(is_device_path(r"::mtp\5a241jea"));
    assert!(is_device_path(r"::MTP\5a241jea\Internal shared storage"));
    assert!(!is_device_path(r"C:\::mtp\x"));
    assert!(!is_device_path(r"::mt"));
    assert!(!is_device_path(r"\\server\share"));
}

#[test]
fn the_root_is_the_prefix_and_the_key() {
    assert_eq!(Some(14), device_root_len(r"::mtp\5a241jea"));
    assert_eq!(Some(14), device_root_len(r"::mtp\5a241jea\DCIM"));
    assert_eq!(None, device_root_len(r"::mtp\"));
    assert_eq!(14, root_len(r"::mtp\5a241jea\Internal shared storage\DCIM"));
}

#[test]
fn canonicalize_folds_case_and_never_qualifies_against_the_current_directory() {
    assert_eq!(
        r"::MTP\5A241JEA\INTERNAL SHARED STORAGE\DCIM",
        PathKey::canonicalize(r"::mtp\5a241jea\Internal shared storage\DCIM\").unwrap()
    );
    assert_eq!(
        r"::MTP\5A241JEA",
        PathKey::canonicalize(r"::mtp\5a241jea\").unwrap()
    );
    assert_eq!(
        r"::mtp\k\a\b",
        PathKey::normalize_display(r"::mtp\k/a/b").unwrap()
    );
}

#[test]
fn no_file_api_resolves_a_device_path_and_none_waits_to_say_so() {
    let path = r"::mtp\5a241jea\Internal shared storage\DCIM";
    let started = Instant::now();
    for _ in 0..50 {
        assert!(!std::path::Path::new(path).exists());
        assert!(!std::path::Path::new(path).is_dir());
        assert!(std::fs::read_dir(path).is_err());
    }
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "took {:?}",
        started.elapsed()
    );
}
