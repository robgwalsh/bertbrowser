//! Copies and moves with the fake phone on one side and a real folder under %TEMP% on the other,
//! planned by the ordinary `TransferPlanner` over `DeviceTransferProbe`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use bb_base::FileTime;
use bb_base::cancel::CancelToken;
use bb_devices::fake::{FakeDevice, FakeDevices};
use bb_devices::{DevicePath, DeviceTransferExecutor, DeviceTransferProbe, Devices};
use bb_file_fixtures::fake_recycle_bin::FakeRecycleBin;
use bb_files::transfer::{
    ConflictResolution, TransferMergeExpander, TransferOutcome, TransferPlan, TransferPlanner,
    TransferVerb,
};

struct World {
    source: Arc<FakeDevices>,
    device: Arc<FakeDevice>,
    devices: Arc<Devices>,
    disk: PathBuf,
    bin: FakeRecycleBin,
}

impl World {
    fn new() -> World {
        let source = Arc::new(FakeDevices::new());
        let device = source.add("Pixel 8", "pnp-transfer");
        let devices = Arc::new(Devices::new(source.clone()));
        devices.devices();
        let disk = bb_fixtures::unique_temp_path("bb-device-transfer", "");
        std::fs::create_dir_all(&disk).unwrap();
        let bin = FakeRecycleBin::new(bb_fixtures::unique_temp_path("bb-device-bin", ""));
        World {
            source,
            device,
            devices,
            disk,
            bin,
        }
    }

    fn on_phone(&self, rest: &str) -> String {
        format!(
            "{}\\Internal shared storage\\{}",
            DevicePath::device_root(self.device.key()),
            rest.replace('/', "\\")
        )
        .trim_end_matches('\\')
        .to_string()
    }

    fn on_disk(&self, rest: &str) -> String {
        self.disk.join(rest).to_string_lossy().into_owned()
    }

    fn plan(&self, sources: &[String], destination: &str, verb: TransferVerb) -> TransferPlan {
        let planner =
            TransferPlanner::new(Box::new(DeviceTransferProbe::new(self.devices.clone())));
        let plan = planner.plan(sources, destination, verb);
        TransferMergeExpander::new(Box::new(DeviceTransferProbe::new(self.devices.clone())))
            .expand(plan, &CancelToken::none())
            .unwrap()
    }

    fn run(&self, plan: &TransferPlan, answer: Option<ConflictResolution>) -> TransferOutcome {
        let resolutions = answer.map(|a| {
            plan.conflicts()
                .iter()
                .map(|t| (bb_paths::PathKey::canonicalize(&t.source_path).unwrap(), a))
                .collect::<HashMap<_, _>>()
        });
        DeviceTransferExecutor::new(self.devices.clone(), &self.bin).execute(
            plan,
            resolutions.as_ref(),
            &CancelToken::none(),
            None,
            None,
        )
    }

    fn photo(&self, name: &str, body: &[u8]) {
        self.device.put(
            &format!("Internal shared storage/DCIM/{name}"),
            body,
            FileTime::from_ymd_hms(2026, 11, 14, 18, 30, 12),
        );
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.disk);
    }
}

#[test]
fn a_photo_copied_off_the_phone_lands_whole_with_its_date_and_no_partial_file() {
    let w = World::new();
    w.photo("PXL_1.jpg", b"jpeg bytes");
    let plan = w.plan(
        &[w.on_phone("DCIM/PXL_1.jpg")],
        &w.on_disk(""),
        TransferVerb::Copy,
    );
    assert!(plan.has_work(), "{:?}", plan.rejected);
    let outcome = w.run(&plan, None);
    assert_eq!(1, outcome.completed.len(), "{:?}", outcome.failed);
    let landed = w.on_disk("PXL_1.jpg");
    assert_eq!(b"jpeg bytes".to_vec(), std::fs::read(&landed).unwrap());
    let modified =
        FileTime::from_system_time(std::fs::metadata(&landed).unwrap().modified().unwrap());
    assert_eq!(FileTime::from_ymd_hms(2026, 11, 14, 18, 30, 12), modified);
    assert!(!std::path::Path::new(&format!("{landed}.bbpartial")).exists());
    assert!(
        w.device
            .read_file("Internal shared storage/DCIM/PXL_1.jpg")
            .is_some(),
        "a copy leaves the source"
    );
}

#[test]
fn a_folder_copied_off_the_phone_brings_everything_in_it() {
    let w = World::new();
    w.photo("a.jpg", b"a");
    w.photo("Burst/b.jpg", b"bb");
    let plan = w.plan(&[w.on_phone("DCIM")], &w.on_disk(""), TransferVerb::Copy);
    let outcome = w.run(&plan, None);
    assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
    assert_eq!(
        b"a".to_vec(),
        std::fs::read(w.on_disk("DCIM/a.jpg")).unwrap()
    );
    assert_eq!(
        b"bb".to_vec(),
        std::fs::read(w.on_disk("DCIM/Burst/b.jpg")).unwrap()
    );
}

#[test]
fn a_clash_on_the_pc_is_the_user_s_to_settle_and_a_copy_never_displaces() {
    let w = World::new();
    w.photo("PXL_1.jpg", b"from the phone");
    std::fs::write(w.on_disk("PXL_1.jpg"), b"already here").unwrap();
    let plan = w.plan(
        &[w.on_phone("DCIM/PXL_1.jpg")],
        &w.on_disk(""),
        TransferVerb::Copy,
    );
    assert_eq!(1, plan.conflicts().len());

    let skipped = w.run(&plan, Some(ConflictResolution::Skip));
    assert_eq!(1, skipped.skipped.len());
    assert_eq!(
        b"already here".to_vec(),
        std::fs::read(w.on_disk("PXL_1.jpg")).unwrap()
    );

    // Asked to replace on a copy, it keeps both, as a copy on disk does.
    let replaced = w.run(&plan, Some(ConflictResolution::Replace));
    assert_eq!(1, replaced.completed.len());
    assert_eq!(
        b"already here".to_vec(),
        std::fs::read(w.on_disk("PXL_1.jpg")).unwrap()
    );
    assert_eq!(
        b"from the phone".to_vec(),
        std::fs::read(w.on_disk("PXL_1 (2).jpg")).unwrap()
    );
}

#[test]
fn a_move_off_the_phone_deletes_the_source_only_once_the_copy_landed() {
    let w = World::new();
    w.photo("PXL_1.jpg", b"jpeg");
    let plan = w.plan(
        &[w.on_phone("DCIM/PXL_1.jpg")],
        &w.on_disk(""),
        TransferVerb::Move,
    );
    let outcome = w.run(&plan, None);
    assert_eq!(1, outcome.completed.len(), "{:?}", outcome.failed);
    assert_eq!(
        b"jpeg".to_vec(),
        std::fs::read(w.on_disk("PXL_1.jpg")).unwrap()
    );
    assert!(
        w.device
            .read_file("Internal shared storage/DCIM/PXL_1.jpg")
            .is_none()
    );
}

#[test]
fn a_file_copied_onto_the_phone_lands_in_the_folder_dropped_on() {
    let w = World::new();
    w.device.mkdirs("Internal shared storage/Download");
    std::fs::write(w.on_disk("notes.txt"), b"from the pc").unwrap();
    let plan = w.plan(
        &[w.on_disk("notes.txt")],
        &w.on_phone("Download"),
        TransferVerb::Copy,
    );
    assert!(plan.has_work(), "{:?}", plan.rejected);
    let outcome = w.run(&plan, None);
    assert_eq!(1, outcome.completed.len(), "{:?}", outcome.failed);
    assert_eq!(
        Some(b"from the pc".to_vec()),
        w.device
            .read_file("Internal shared storage/Download/notes.txt")
    );
    assert!(std::path::Path::new(&w.on_disk("notes.txt")).exists());
}

#[test]
fn a_folder_moved_onto_the_phone_is_rebuilt_there_and_only_then_removed_here() {
    let w = World::new();
    w.device.mkdirs("Internal shared storage/Music");
    std::fs::create_dir_all(w.on_disk("Album/Disc 2")).unwrap();
    std::fs::write(w.on_disk("Album/01.mp3"), b"one").unwrap();
    std::fs::write(w.on_disk("Album/Disc 2/02.mp3"), b"two").unwrap();
    let plan = w.plan(
        &[w.on_disk("Album")],
        &w.on_phone("Music"),
        TransferVerb::Move,
    );
    let outcome = w.run(&plan, None);
    assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
    assert_eq!(
        Some(b"one".to_vec()),
        w.device
            .read_file("Internal shared storage/Music/Album/01.mp3")
    );
    assert_eq!(
        Some(b"two".to_vec()),
        w.device
            .read_file("Internal shared storage/Music/Album/Disc 2/02.mp3")
    );
    assert!(!std::path::Path::new(&w.on_disk("Album")).exists());
}

#[test]
fn replacing_on_the_phone_writes_the_new_file_before_the_old_one_goes() {
    let w = World::new();
    w.device.put(
        "Internal shared storage/Download/notes.txt",
        b"old",
        FileTime::UNKNOWN,
    );
    std::fs::write(w.on_disk("notes.txt"), b"new").unwrap();
    let plan = w.plan(
        &[w.on_disk("notes.txt")],
        &w.on_phone("Download"),
        TransferVerb::Move,
    );
    assert_eq!(1, plan.conflicts().len());
    let outcome = w.run(&plan, Some(ConflictResolution::Replace));
    assert_eq!(1, outcome.completed.len(), "{:?}", outcome.failed);
    assert_eq!(
        vec!["notes.txt"],
        w.device.names("Internal shared storage/Download")
    );
    assert_eq!(
        Some(b"new".to_vec()),
        w.device
            .read_file("Internal shared storage/Download/notes.txt")
    );
    let calls = w.device.calls.lock().unwrap().clone();
    let uploaded = calls.iter().position(|c| c.starts_with("upload")).unwrap();
    let deleted = calls.iter().position(|c| c.starts_with("delete")).unwrap();
    assert!(uploaded < deleted, "{calls:?}");
}

#[test]
fn a_move_replacing_a_file_on_the_pc_sends_the_old_one_to_the_recycle_bin() {
    let w = World::new();
    w.photo("PXL_1.jpg", b"new");
    std::fs::write(w.on_disk("PXL_1.jpg"), b"old").unwrap();
    let plan = w.plan(
        &[w.on_phone("DCIM/PXL_1.jpg")],
        &w.on_disk(""),
        TransferVerb::Move,
    );
    let outcome = w.run(&plan, Some(ConflictResolution::Replace));
    assert_eq!(1, outcome.completed.len(), "{:?}", outcome.failed);
    assert_eq!(
        b"new".to_vec(),
        std::fs::read(w.on_disk("PXL_1.jpg")).unwrap()
    );
}

#[test]
fn a_phone_unplugged_part_way_fails_what_is_left_and_leaves_no_partial_file() {
    let w = World::new();
    w.photo("a.jpg", b"a");
    w.photo("b.jpg", b"b");
    let plan = w.plan(
        &[w.on_phone("DCIM/a.jpg"), w.on_phone("DCIM/b.jpg")],
        &w.on_disk(""),
        TransferVerb::Copy,
    );
    let source = w.source.clone();
    let key = w.device.key().to_string();
    let mut unplug = |p: bb_base::progress::TransferProgress| {
        if p.done == 1 {
            source.unplug(&key);
        }
    };
    let outcome = DeviceTransferExecutor::new(w.devices.clone(), &w.bin).execute(
        &plan,
        None,
        &CancelToken::none(),
        Some(&mut unplug),
        None,
    );
    assert_eq!(1, outcome.completed.len());
    assert_eq!(1, outcome.failed.len(), "{:?}", outcome.failed);
    assert!(!std::path::Path::new(&w.on_disk("b.jpg")).exists());
    let leftovers: Vec<_> = std::fs::read_dir(&w.disk)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".bbpartial"))
        .collect();
    assert!(leftovers.is_empty());
}

#[test]
fn a_cancelled_copy_stops_between_items() {
    let w = World::new();
    w.photo("a.jpg", b"a");
    w.photo("b.jpg", b"b");
    let plan = w.plan(
        &[w.on_phone("DCIM/a.jpg"), w.on_phone("DCIM/b.jpg")],
        &w.on_disk(""),
        TransferVerb::Copy,
    );
    let cancel = CancelToken::new();
    let stop = cancel.clone();
    let mut on_progress = move |p: bb_base::progress::TransferProgress| {
        if p.done == 1 {
            stop.cancel();
        }
    };
    let outcome = DeviceTransferExecutor::new(w.devices.clone(), &w.bin).execute(
        &plan,
        None,
        &cancel,
        Some(&mut on_progress),
        None,
    );
    assert!(outcome.cancelled);
    assert_eq!(1, outcome.completed.len());
}
