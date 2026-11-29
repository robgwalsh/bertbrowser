use bb_base::FileTime;
use bb_devices::{DeviceObject, DeviceThumbCache};

fn photo(id: &str, size: i64, modified: i64) -> DeviceObject {
    DeviceObject {
        id: id.to_string(),
        persistent_id: format!("p-{id}"),
        name: format!("{id}.jpg"),
        is_folder: false,
        size,
        modified: FileTime(modified),
    }
}

fn temp_root(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("bb-device-thumbs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    root
}

#[test]
fn a_kept_thumbnail_is_found_again_and_an_edited_photo_is_not_served_the_old_one() {
    let root = temp_root("edit");
    let cache = DeviceThumbCache::new(&root, DeviceThumbCache::DEFAULT_CAP_BYTES);
    let before = photo("o1", 100, 1);
    assert_eq!(None, cache.get("k", &before));
    let file = cache.put("k", &before, b"thumb").unwrap();
    assert_eq!(Some(file.clone()), cache.get("k", &before));
    assert_eq!(b"thumb".to_vec(), std::fs::read(file).unwrap());

    let edited = photo("o1", 120, 2);
    assert_eq!(None, cache.get("k", &edited), "same object, new bytes");
    assert_eq!(
        None,
        cache.get("other", &before),
        "same object, other phone"
    );
    cache.clear();
    assert_eq!(None, cache.get("k", &before));
    assert_eq!(0, cache.size());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn past_its_cap_the_oldest_thumbnails_go_first() {
    let root = temp_root("cap");
    let cache = DeviceThumbCache::new(&root, 10);
    let old = photo("old", 1, 1);
    cache.put("k", &old, &[0u8; 6]).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    let new = photo("new", 1, 1);
    cache.put("k", &new, &[0u8; 6]).unwrap();
    cache.trim();
    assert_eq!(None, cache.get("k", &old));
    assert!(cache.get("k", &new).is_some());
    let _ = std::fs::remove_dir_all(&root);
}
