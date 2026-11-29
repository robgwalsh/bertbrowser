//! A phone browsed as folders, through the harness's canned Pixel 8 (`seams::canned_devices`).

use serde_json::Value;

use crate::common::Fixture;

fn phone_root() -> String {
    let key = bb_devices::DevicePath::key_for(bb_app::CANNED_PHONE_PNP_ID);
    bb_devices::DevicePath::device_root(&key)
}

fn state(f: &Fixture, id: &str) -> Value {
    serde_json::from_str(&f.app.command_state_json(id).expect("a command")).unwrap()
}

#[test]
fn a_phone_lists_its_storage_then_its_folders_and_photos() {
    let f = Fixture::new();
    let root = phone_root();
    f.app.navigate(f.tab, &root).unwrap();
    f.settle();
    assert_eq!(vec!["Internal shared storage"], f.names());
    let info = f.app.tab_info(f.tab).unwrap();
    assert_eq!("Pixel 8", info.title, "the device's name, never its key");
    assert!(!info.can_up, "a device is a root");

    f.app
        .navigate(
            f.tab,
            &format!(r"{root}\Internal shared storage\DCIM\Camera"),
        )
        .unwrap();
    f.settle();
    assert_eq!(3, f.names().len(), "{:?}", f.names());
    assert!(f.names().iter().all(|n| n.starts_with("PXL_")));
    let crumbs: Vec<String> = f
        .app
        .breadcrumb(f.tab)
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(
        vec!["Pixel 8", "Internal shared storage", "DCIM", "Camera"],
        crumbs
    );

    f.app.up(f.tab).unwrap();
    f.settle();
    assert_eq!(vec!["Camera"], f.names());
    let rows = f.app.listing(f.tab).unwrap();
    assert_eq!(
        None,
        rows.rows()[0].size,
        "a device folder's size is unknown, never 0"
    );
}

#[test]
fn a_folder_that_is_not_on_the_phone_is_the_banner_s_to_say() {
    let f = Fixture::new();
    let root = phone_root();
    f.app
        .navigate(f.tab, &format!(r"{root}\Internal shared storage\Nowhere"))
        .unwrap();
    f.settle();
    let info = f.app.tab_info(f.tab).unwrap();
    assert!(info.error.is_some(), "{info:?}");
}

#[test]
fn verbs_that_need_a_disk_path_are_off_on_a_phone_and_say_why() {
    let f = Fixture::new();
    let root = phone_root();
    f.app
        .navigate(f.tab, &format!(r"{root}\Internal shared storage\Download"))
        .unwrap();
    f.settle();
    f.select_names(&["notes.txt"]);
    for id in ["file.compress", "file.checksum", "app.bookmark-folder"] {
        let s = state(&f, id);
        assert_eq!(
            "Not available on a phone or camera.", s["whyNot"],
            "{id}: {s}"
        );
    }
}

#[test]
fn opening_a_file_on_the_phone_opens_a_copy_of_it() {
    let f = Fixture::new();
    let root = phone_root();
    f.app
        .navigate(f.tab, &format!(r"{root}\Internal shared storage\Download"))
        .unwrap();
    f.settle();
    f.app.open_item(f.tab, f.index_of("notes.txt")).unwrap();
    assert!(crate::common::eventually(5_000, || !f
        .probes
        .launches()
        .is_empty()));
    let launched = f.probes.launches();
    let copy = std::path::Path::new(&launched[0].0);
    assert!(
        copy.starts_with(std::env::temp_dir().join("bertbrowser-device")),
        "{copy:?}"
    );
    assert_eq!(
        b"Copied off the phone.\r\n".to_vec(),
        std::fs::read(copy).unwrap()
    );
    // The harness's launcher records the launch and refuses it, which the status line passes on.
    assert!(
        f.status().contains("notes.txt was not launched"),
        "{}",
        f.status()
    );
}

#[test]
fn a_photo_s_thumbnail_is_fetched_once_then_served_from_the_cache() {
    let f = Fixture::new();
    let root = phone_root();
    let camera = format!(r"{root}\Internal shared storage\DCIM\Camera");
    f.app.navigate(f.tab, &camera).unwrap();
    f.settle();
    let photo = format!(r"{camera}\{}", f.names()[0]);
    let ask = || call(&f, "devices.thumb", serde_json::json!({ "path": photo }));

    assert_eq!("pending", ask()["state"]);
    assert!(
        crate::common::eventually(5_000, || ask()["state"] == "ready"),
        "{} {:?}",
        ask(),
        walk(&f.data)
    );
    let file = ask()["file"].as_str().unwrap().to_string();
    assert_eq!(b"BM", &std::fs::read(&file).unwrap()[..2]);
    assert!(file.starts_with(&*f.data.to_string_lossy()), "{file}");

    let size = call(&f, "devices.thumbs-size", serde_json::json!({}));
    assert!(size["bytes"].as_u64().unwrap() > 0);
    call(&f, "devices.thumbs-clear", serde_json::json!({}));
    assert!(!std::path::Path::new(&file).exists());

    // A folder has no thumbnail, and nothing is fetched for one.
    let folder = call(
        &f,
        "devices.thumb",
        serde_json::json!({ "path": format!(r"{root}\Internal shared storage\DCIM") }),
    );
    assert_ne!("ready", folder["state"]);
}

#[test]
fn a_photo_copied_off_the_phone_goes_through_the_queue_and_lands_on_the_pc() {
    let f = Fixture::new();
    let root = phone_root();
    let photo = format!(r"{root}\Internal shared storage\DCIM\Camera\PXL_20261110_183012345.jpg");
    let op = f
        .app
        .op_copy(vec![photo.clone()], &f.root.to_string_lossy())
        .unwrap();
    let (ok, message) = f.wait_op(op);
    assert!(ok, "{message}");
    let landed = f.root.join("PXL_20261110_183012345.jpg");
    assert_eq!(b"BM", &std::fs::read(&landed).unwrap()[..2]);
    assert!(
        f.names()
            .contains(&"PXL_20261110_183012345.jpg".to_string())
    );
}

#[test]
fn a_file_copied_onto_the_phone_appears_in_its_folder() {
    let f = Fixture::new();
    let root = phone_root();
    let download = format!(r"{root}\Internal shared storage\Download");
    let op = f.app.op_copy(vec![f.path("notes.txt")], &download).unwrap();
    let (ok, message) = f.wait_op(op);
    assert!(ok, "{message}");
    f.app.navigate(f.tab, &download).unwrap();
    f.settle();
    // The phone already held a notes.txt: the copy kept both.
    let mut names = f.names();
    names.sort();
    assert_eq!(vec!["notes (2).txt", "notes.txt"], names);
}

#[test]
fn a_delete_on_the_phone_asks_as_a_permanent_one_and_removes_it() {
    let f = Fixture::new();
    let root = phone_root();
    let download = format!(r"{root}\Internal shared storage\Download");
    f.app.navigate(f.tab, &download).unwrap();
    f.settle();
    let card: Value = serde_json::from_str(
        &f.app
            .ops_query("delete-preview", &serde_json::json!({ "paths": [format!(r"{download}\notes.txt")], "permanent": false }).to_string())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(true, card["device"], "{card}");
    assert_eq!(
        true, card["permanent"],
        "a phone has no Recycle Bin, whatever key asked"
    );
    assert!(
        card["undoHint"]
            .as_str()
            .unwrap()
            .contains("no Recycle Bin")
    );
    let op = f
        .app
        .op_delete(
            vec![format!(r"{download}\notes.txt")],
            bb_core::delete::DeleteMode::Recycle,
        )
        .unwrap();
    let (ok, message) = f.wait_op(op);
    assert!(ok, "{message}");
    f.settle();
    assert!(f.names().is_empty(), "{:?}", f.names());
}

#[test]
fn a_rename_and_a_new_folder_on_the_phone() {
    let f = Fixture::new();
    let root = phone_root();
    let download = format!(r"{root}\Internal shared storage\Download");
    f.app.navigate(f.tab, &download).unwrap();
    f.settle();
    let op = f
        .app
        .op_rename(vec![format!(r"{download}\notes.txt")], "renamed.txt")
        .unwrap();
    assert!(f.wait_op(op).0);
    f.settle();
    assert_eq!(vec!["renamed.txt"], f.names());

    let op = f
        .app
        .new_item(f.tab, "Holiday", bb_core::newitem::NewItemKind::Folder)
        .unwrap();
    assert!(f.wait_op(op).0);
    f.settle();
    let mut names = f.names();
    names.sort();
    assert_eq!(vec!["Holiday", "renamed.txt"], names);
}

#[test]
fn a_photo_taken_while_the_camera_roll_is_open_appears_without_a_refresh() {
    let phone = bb_app::canned_devices();
    let held = phone.clone();
    let f = Fixture::with_seams(|_| {}, move |s| s.devices = held);
    let root = phone_root();
    f.app
        .navigate(
            f.tab,
            &format!(r"{root}\Internal shared storage\DCIM\Camera"),
        )
        .unwrap();
    f.settle();
    assert_eq!(3, f.names().len());

    let key = bb_devices::DevicePath::key_for(bb_app::CANNED_PHONE_PNP_ID);
    phone.device(&key).unwrap().put(
        "Internal shared storage/DCIM/Camera/PXL_new.jpg",
        b"new",
        bb_core::FileTime::UNKNOWN,
    );
    phone.announce(&key);
    assert!(
        crate::common::eventually(5_000, || f.names().contains(&"PXL_new.jpg".to_string())),
        "{:?}",
        f.names()
    );
}

fn walk(dir: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        out.push(e.path().to_string_lossy().into_owned());
        if e.path().is_dir() {
            out.extend(walk(&e.path()));
        }
    }
    out
}

fn call(f: &Fixture, verb: &str, args: Value) -> Value {
    serde_json::from_str(&f.app.tools(verb, &args.to_string()).unwrap()).unwrap()
}

#[test]
fn a_photo_on_the_phone_previews_from_memory() {
    let f = Fixture::new();
    let root = phone_root();
    f.app
        .navigate(
            f.tab,
            &format!(r"{root}\Internal shared storage\DCIM\Camera"),
        )
        .unwrap();
    f.settle();
    let name = f.names()[0].clone();
    f.select_names(&[&name]);
    let model: Value = serde_json::from_str(&f.app.preview_build(f.tab, 0).unwrap()).unwrap();
    assert_eq!("image", model["state"], "{model}");
    assert_eq!(
        true, model["inArchive"],
        "read into memory, not opened by path"
    );
    let bytes = f
        .app
        .preview_read(&format!(
            r"{root}\Internal shared storage\DCIM\Camera\{name}"
        ))
        .unwrap();
    assert_eq!(b"BM", &bytes[..2]);
}
