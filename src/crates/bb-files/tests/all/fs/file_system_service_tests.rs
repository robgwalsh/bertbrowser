// LocalFileSystem::list_directory reads FindFirstFileExW itself: what `read_dir` used to take care of
// (the dot entries, an empty folder, a missing one, a path past MAX_PATH) is checked here.
use std::fs;
use std::os::windows::fs::MetadataExt;

use bb_files::fs::{FileSystemService, LocalFileSystem};
use bb_fixtures::unique_temp_path;

#[test]
fn a_listing_has_every_child_and_nothing_else() {
    let root = unique_temp_path("list", "");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("a.txt"), b"hello").unwrap();
    fs::write(root.join("ünï €.md"), b"").unwrap();
    let dir = root.to_string_lossy().to_string();

    let mut entries = LocalFileSystem.list_directory(&dir).unwrap();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["a.txt", "sub", "ünï €.md"]);

    let file = &entries[0];
    let meta = fs::metadata(root.join("a.txt")).unwrap();
    assert_eq!(file.full_path, format!("{dir}\\a.txt"));
    assert!(!file.is_directory);
    assert_eq!(file.size_bytes, 5);
    assert_eq!(file.modified_utc.0, meta.last_write_time() as i64);
    assert_eq!(file.created_utc.0, meta.creation_time() as i64);
    assert_eq!(file.attributes, meta.file_attributes());

    let sub = &entries[1];
    assert!(sub.is_directory);
    assert_eq!(sub.size_bytes, -1);

    // A trailing separator names the same folder.
    assert_eq!(
        LocalFileSystem
            .list_directory(&format!("{dir}\\"))
            .unwrap()
            .len(),
        3
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_empty_folder_lists_nothing_and_a_missing_one_fails() {
    let root = unique_temp_path("list-empty", "");
    fs::create_dir_all(&root).unwrap();
    let dir = root.to_string_lossy().to_string();
    assert!(LocalFileSystem.list_directory(&dir).unwrap().is_empty());
    assert!(
        LocalFileSystem
            .list_directory(&format!("{dir}\\missing"))
            .is_err()
    );
    // A file is not a folder.
    fs::write(root.join("f"), b"").unwrap();
    assert!(
        LocalFileSystem
            .list_directory(&format!("{dir}\\f"))
            .is_err()
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_folder_past_max_path_lists() {
    let root = unique_temp_path("list-long", "");
    let mut deep = root.clone();
    while deep.as_os_str().len() < 300 {
        deep.push("a-rather-long-folder-name-0123456789");
    }
    let verbatim = format!(r"\\?\{}", deep.display());
    fs::create_dir_all(&verbatim).unwrap();
    fs::write(format!(r"{verbatim}\leaf.txt"), b"x").unwrap();

    let entries = LocalFileSystem
        .list_directory(&deep.to_string_lossy())
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "leaf.txt");
    assert_eq!(
        entries[0].full_path,
        format!(r"{}\leaf.txt", deep.display())
    );
    fs::remove_dir_all(format!(r"\\?\{}", root.display())).unwrap();
}
