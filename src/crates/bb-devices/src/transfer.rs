//! Copying and moving with a phone on either side.
//!
//! **Planning is the ordinary `TransferPlanner`'s**, handed [`DeviceTransferProbe`], which answers a
//! `::mtp\` path from the device and anything else from the disk. So every rule that protects data
//! applies unchanged, the conflicts dialog gets the plan it always gets, and a folder landing on a
//! folder of the same name merges as it would on disk. **Execution is [`DeviceTransferExecutor`]'s**:
//! the disk executor renames and stages, which a device cannot do.
//!
//! The executor keeps the house shape: each item is checked against the live state just before it is
//! written, and one item's failure never affects the others. Its own rules, since **no device transfer
//! has an undo record**:
//! - a copy never displaces anything (`Replace` and `Overwrite` become `KeepBoth`, as on disk);
//! - a move that replaces sends what it displaced on disk to the Recycle Bin, and on a device deletes
//!   it only after the new file has fully landed beside it;
//! - a file being written to disk is written as a hidden `*.bbpartial` sibling and renamed into place
//!   once every byte is in, so a cancel or an unplugged phone never leaves a truncated file under the
//!   real name; on a device an upload that does not finish leaves no object at all;
//! - a move deletes its source only once the copy has landed whole, and pause and cancel are heard
//!   between chunks, never inside one.

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bb_base::FileTime;
use bb_base::cancel::CancelToken;
use bb_base::devices::{DevicePath, is_device_path};
use bb_base::fs::DirectoryRemoval;
use bb_base::progress::{PauseGate, TransferProgress};
use bb_files::delete::{DeleteDisposition, PlannedDelete, RecycleBin};
use bb_files::transfer::{
    CompletedTransfer, ConflictResolution, EntryKind, FailedTransfer, FileSystemTransferProbe,
    PlannedTransfer, Resolutions, TransferEntry, TransferEntrySource, TransferOutcome,
    TransferPlan, TransferProbe, TransferVerb,
};

use crate::browser::Devices;
use crate::model::DeviceObject;

/// Answers the planner's questions about a device path from the device, and about any other from disk.
pub struct DeviceTransferProbe {
    devices: Arc<Devices>,
    disk: FileSystemTransferProbe,
}

impl DeviceTransferProbe {
    pub fn new(devices: Arc<Devices>) -> DeviceTransferProbe {
        DeviceTransferProbe {
            devices,
            disk: FileSystemTransferProbe,
        }
    }

    fn object(&self, path: &str) -> Option<DeviceObject> {
        let parsed = DevicePath::parse(path)?;
        self.devices
            .resolve(&parsed, &CancelToken::none())
            .ok()
            .map(|(_, o)| o)
    }
}

impl TransferProbe for DeviceTransferProbe {
    fn directory_exists(&self, path: &str) -> bool {
        if is_device_path(path) {
            return self.object(path).is_some_and(|o| o.is_folder);
        }
        self.disk.directory_exists(path)
    }

    fn file_exists(&self, path: &str) -> bool {
        if is_device_path(path) {
            return self.object(path).is_some_and(|o| !o.is_folder);
        }
        self.disk.file_exists(path)
    }

    fn kind(&self, path: &str) -> EntryKind {
        if is_device_path(path) {
            return match self.object(path) {
                None => EntryKind::Missing,
                Some(o) if o.is_folder => EntryKind::Directory,
                Some(_) => EntryKind::File,
            };
        }
        self.disk.kind(path)
    }

    /// A device has no links: its path is its own.
    fn resolve_final_path(&self, path: &str) -> String {
        if is_device_path(path) {
            return path.to_string();
        }
        self.disk.resolve_final_path(path)
    }
}

impl TransferEntrySource for DeviceTransferProbe {
    fn entries(&self, directory: &str) -> Vec<TransferEntry> {
        let Some(folder) = DevicePath::parse(directory) else {
            return self.disk.entries(directory);
        };
        let Ok(listing) = self.devices.list(&folder, &CancelToken::none()) else {
            return Vec::new();
        };
        listing
            .iter()
            .map(|o| TransferEntry {
                name: o.name.clone(),
                full_path: folder.join(&o.name).to_string(),
                is_directory: o.is_folder,
                is_reparse_point: false,
                size_bytes: o.size.max(0),
                modified_utc: o.modified,
            })
            .collect()
    }
}

/// What a transfer reports as it goes.
struct Run<'p> {
    progress: Option<&'p mut dyn FnMut(TransferProgress)>,
    report: TransferProgress,
    last: Instant,
}

impl Run<'_> {
    fn emit(&mut self, force: bool) {
        if !force && self.last.elapsed() < Duration::from_millis(100) {
            return;
        }
        self.last = Instant::now();
        if let Some(p) = self.progress.as_mut() {
            p(self.report.clone());
        }
    }
}

/// The reason a write stopped: cancelled (or a pause that ended in a cancel), or a failure.
fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Cancelled.")
}

pub struct DeviceTransferExecutor<'a> {
    devices: Arc<Devices>,
    recycle: &'a dyn RecycleBin,
    probe: DeviceTransferProbe,
}

impl<'a> DeviceTransferExecutor<'a> {
    pub fn new(devices: Arc<Devices>, recycle: &'a dyn RecycleBin) -> DeviceTransferExecutor<'a> {
        DeviceTransferExecutor {
            probe: DeviceTransferProbe::new(devices.clone()),
            devices,
            recycle,
        }
    }

    /// The bytes and files a plan will move, as far as the listings already know: a phone's files
    /// have their sizes in the listing, a folder does not.
    pub fn known_bytes(&self, plan: &TransferPlan) -> (i64, usize) {
        let mut bytes = 0;
        let mut files = 0;
        for t in plan.transfers.iter().filter(|t| !t.is_directory) {
            files += 1;
            bytes += match DevicePath::parse(&t.source_path) {
                Some(p) => self.devices.cached(&p).map_or(0, |o| o.size.max(0)),
                None => std::fs::metadata(&t.source_path).map_or(0, |m| m.len() as i64),
            };
        }
        (bytes, files)
    }

    pub fn execute(
        &self,
        plan: &TransferPlan,
        resolutions: Option<&Resolutions>,
        cancel: &CancelToken,
        progress: Option<&mut dyn FnMut(TransferProgress)>,
        pause: Option<&PauseGate>,
    ) -> TransferOutcome {
        let mut run = Run {
            progress,
            report: TransferProgress {
                done: 0,
                total: plan.transfers.len(),
                current_name: String::new(),
                bytes_done: 0,
                current_item_bytes: 0,
                current_item_total: 0,
            },
            last: Instant::now(),
        };
        let mut completed = Vec::new();
        let mut skipped = Vec::new();
        let mut failed = Vec::new();
        let mut cancelled = false;
        for transfer in &plan.transfers {
            if cancel.is_cancelled() || pause.is_some_and(|g| !g.wait(cancel)) {
                cancelled = true;
                break;
            }
            run.report.current_name = transfer.name().to_string();
            run.report.current_item_bytes = 0;
            run.report.current_item_total = 0;
            run.emit(true);
            let resolution = Self::resolution(resolutions, transfer, plan.verb);
            match self.execute_one(plan, transfer, resolution, cancel, pause, &mut run) {
                Ok(Some(final_path)) => completed.push(CompletedTransfer {
                    source_path: transfer.source_path.clone(),
                    final_path,
                    is_directory: transfer.is_directory,
                    displaced_stage_path: None,
                    written: None,
                }),
                Ok(None) => skipped.push(transfer.source_path.clone()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                    cancelled = true;
                    break;
                }
                Err(e) => failed.push(FailedTransfer::new(
                    &transfer.source_path,
                    format!("'{}' \u{2014} {}", transfer.name(), message_of(&e)),
                )),
            }
            run.report.done += 1;
        }
        run.report.current_name.clear();
        run.emit(true);
        TransferOutcome::new(
            plan.verb,
            &plan.destination_directory,
            completed,
            skipped,
            failed,
            Vec::new(),
            cancelled,
        )
    }

    /// What the user chose for a clash. A copy only ever adds, here as on disk.
    fn resolution(
        resolutions: Option<&Resolutions>,
        transfer: &PlannedTransfer,
        verb: TransferVerb,
    ) -> ConflictResolution {
        let chosen = resolutions
            .and_then(|r| {
                bb_paths::PathKey::canonicalize(&transfer.source_path)
                    .ok()
                    .and_then(|key| r.get(&key).copied())
            })
            .unwrap_or(ConflictResolution::KeepBoth);
        match (verb, chosen) {
            (TransferVerb::Copy, ConflictResolution::Replace | ConflictResolution::Overwrite) => {
                ConflictResolution::KeepBoth
            }
            (_, ConflictResolution::Overwrite) => ConflictResolution::Replace,
            (_, c) => c,
        }
    }

    /// One item: None when skipped, else where it landed.
    fn execute_one(
        &self,
        plan: &TransferPlan,
        transfer: &PlannedTransfer,
        resolution: ConflictResolution,
        cancel: &CancelToken,
        pause: Option<&PauseGate>,
        run: &mut Run<'_>,
    ) -> io::Result<Option<String>> {
        let source = &transfer.source_path;
        if !self.probe.exists(source) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "it no longer exists.",
            ));
        }
        if !self.probe.directory_exists(&plan.destination_directory) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the destination folder no longer exists.",
            ));
        }
        let mut destination = transfer.destination_path.clone();
        let mut replaces_on_device = false;
        // The plan's clash flag is a snapshot; the destination is asked again now.
        if self.probe.exists(&destination) {
            match resolution {
                ConflictResolution::Skip => return Ok(None),
                ConflictResolution::KeepBoth => {
                    destination = self.unique(&destination, transfer.is_directory)
                }
                ConflictResolution::Replace | ConflictResolution::Overwrite => {
                    if is_device_path(&destination) {
                        // Written beside it first; the old one goes only once the new one is whole.
                        replaces_on_device = true;
                        destination = self.unique(&destination, transfer.is_directory);
                    } else {
                        self.recycle_on_disk(&destination, cancel)?;
                    }
                }
            }
        }

        // Within one device a move is the device's own, when it can: nothing crosses the cable.
        if plan.verb == TransferVerb::Move
            && destination == transfer.destination_path
            && !replaces_on_device
            && let (Some(from), Some(to)) = (
                DevicePath::parse(source),
                DevicePath::parse(&plan.destination_directory),
            )
            && from.key == to.key
            && self.move_within(&from, &to)?
        {
            return Ok(Some(destination));
        }

        self.copy_tree(
            source,
            &destination,
            transfer.is_directory,
            cancel,
            pause,
            run,
        )?;

        if replaces_on_device {
            self.delete_path(&transfer.destination_path)?;
            self.rename_device(
                &destination,
                bb_paths::file_name(&transfer.destination_path),
            )?;
            destination = transfer.destination_path.clone();
        }
        if plan.verb == TransferVerb::Move {
            self.delete_path(source)?;
        }
        Ok(Some(destination))
    }

    fn unique(&self, path: &str, is_directory: bool) -> String {
        bb_paths::UniquePath::for_path(
            path,
            is_directory,
            |p| self.probe.directory_exists(p),
            |p| self.probe.file_exists(p),
        )
    }

    fn recycle_on_disk(&self, path: &str, cancel: &CancelToken) -> io::Result<()> {
        let item = PlannedDelete::new(path, std::path::Path::new(path).is_dir())
            .with_disposition(DeleteDisposition::Recycle);
        let result = self.recycle.recycle(&[item], cancel, None);
        match result.failed.first() {
            Some(f) => Err(io::Error::other(f.message.clone())),
            None => Ok(()),
        }
    }

    /// The device's own move. False when it cannot (many cannot), and the caller copies instead.
    fn move_within(&self, from: &DevicePath, to_folder: &DevicePath) -> io::Result<bool> {
        let cancel = CancelToken::none();
        let (session, object) = self.devices.resolve(from, &cancel)?;
        let (_, folder) = self.devices.resolve(to_folder, &cancel)?;
        match session.move_to(&object.id, &folder.id) {
            Ok(()) => {
                self.devices.note_removed(from);
                self.devices.note_added(to_folder, object);
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::Unsupported => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn copy_tree(
        &self,
        source: &str,
        destination: &str,
        is_directory: bool,
        cancel: &CancelToken,
        pause: Option<&PauseGate>,
        run: &mut Run<'_>,
    ) -> io::Result<()> {
        if !is_directory {
            return self.copy_file(source, destination, cancel, pause, run);
        }
        self.make_folder(destination)?;
        let children = self.probe.entries(source);
        if children.is_empty() && !self.probe.directory_exists(source) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "it no longer exists.",
            ));
        }
        for child in children {
            if cancel.is_cancelled() || pause.is_some_and(|g| !g.wait(cancel)) {
                return Err(stopped());
            }
            let target = join(destination, &child.name);
            self.copy_tree(
                &child.full_path,
                &target,
                child.is_directory,
                cancel,
                pause,
                run,
            )?;
        }
        Ok(())
    }

    fn make_folder(&self, path: &str) -> io::Result<()> {
        let Some(on_device) = DevicePath::parse(path) else {
            return std::fs::create_dir(path).or_else(|e| match e.kind() {
                io::ErrorKind::AlreadyExists if std::path::Path::new(path).is_dir() => Ok(()),
                _ => Err(e),
            });
        };
        if self.probe.directory_exists(path) {
            return Ok(());
        }
        let parent = on_device
            .parent()
            .ok_or_else(|| io::Error::other("a device itself cannot be written"))?;
        let cancel = CancelToken::none();
        let (session, folder) = self.devices.resolve(&parent, &cancel)?;
        let made = session.create_folder(&folder.id, on_device.name())?;
        self.devices.note_added(&parent, made);
        Ok(())
    }

    fn copy_file(
        &self,
        source: &str,
        destination: &str,
        cancel: &CancelToken,
        pause: Option<&PauseGate>,
        run: &mut Run<'_>,
    ) -> io::Result<()> {
        match (DevicePath::parse(source), DevicePath::parse(destination)) {
            (Some(from), None) => self.download(&from, destination, cancel, pause, run),
            (None, Some(to)) => self.upload_file(source, &to, cancel, pause, run),
            (Some(from), Some(to)) => {
                // Through this PC: a device cannot copy, nor send to another.
                let temp = std::env::temp_dir()
                    .join("bertbrowser-device")
                    .join(format!("transfer-{}", std::process::id()));
                std::fs::create_dir_all(&temp)?;
                let staged = temp.join(from.name()).to_string_lossy().into_owned();
                let _ = std::fs::remove_file(&staged);
                let outcome = self
                    .download(&from, &staged, cancel, pause, run)
                    .and_then(|_| self.upload_file(&staged, &to, cancel, pause, run));
                let _ = std::fs::remove_file(&staged);
                outcome
            }
            (None, None) => Err(io::Error::other("neither side is on a device")),
        }
    }

    /// A device file to disk: written as a hidden `.bbpartial` beside its name and renamed in whole.
    fn download(
        &self,
        from: &DevicePath,
        destination: &str,
        cancel: &CancelToken,
        pause: Option<&PauseGate>,
        run: &mut Run<'_>,
    ) -> io::Result<()> {
        let (session, object) = self.devices.resolve(from, cancel)?;
        let partial = format!("{destination}.bbpartial");
        let outcome = (|| -> io::Result<()> {
            let mut file = std::fs::File::create(&partial)?;
            hide(&partial);
            run.report.current_item_total = object.size.max(0);
            let mut written = 0i64;
            session.read(
                &object.id,
                None,
                &mut |chunk| {
                    if cancel.is_cancelled() || pause.is_some_and(|g| !g.wait(cancel)) {
                        return Err(stopped());
                    }
                    io::Write::write_all(&mut file, chunk)?;
                    written += chunk.len() as i64;
                    run.report.current_item_bytes = written;
                    run.report.bytes_done += chunk.len() as i64;
                    run.emit(false);
                    Ok(())
                },
                cancel,
            )?;
            if object.size >= 0 && written != object.size {
                return Err(io::Error::other(format!(
                    "the device sent {written} of {} bytes.",
                    object.size
                )));
            }
            if !object.modified.is_unknown() {
                let _ = file.set_modified(object.modified.to_system_time());
            }
            drop(file);
            unhide(&partial);
            std::fs::rename(&partial, destination)
        })();
        if outcome.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        outcome
    }

    /// A disk file onto a device. The device keeps nothing of an upload that did not finish.
    fn upload_file(
        &self,
        source: &str,
        to: &DevicePath,
        cancel: &CancelToken,
        pause: Option<&PauseGate>,
        run: &mut Run<'_>,
    ) -> io::Result<()> {
        let parent = to
            .parent()
            .ok_or_else(|| io::Error::other("a device itself cannot be written"))?;
        let (session, folder) = self.devices.resolve(&parent, cancel)?;
        let mut file = bb_base::fs::ReadOnlyFile::try_open(source, false)
            .ok_or_else(|| io::Error::other("it could not be read."))?;
        let meta = file.metadata()?;
        let size = meta.len();
        let modified = meta
            .modified()
            .map(FileTime::from_system_time)
            .unwrap_or(FileTime::UNKNOWN);
        run.report.current_item_total = size as i64;
        let base = run.report.bytes_done;
        let made = session.upload(
            &folder.id,
            to.name(),
            size,
            modified,
            &mut file,
            &mut |sent| {
                if cancel.is_cancelled() || pause.is_some_and(|g| !g.wait(cancel)) {
                    return false;
                }
                run.report.current_item_bytes = sent as i64;
                run.report.bytes_done = base + sent as i64;
                run.emit(false);
                true
            },
            cancel,
        );
        let made = match made {
            Ok(m) => m,
            Err(e) if cancel.is_cancelled() => {
                let _ = e;
                return Err(stopped());
            }
            Err(e) => return Err(e),
        };
        self.devices.note_added(&parent, made);
        Ok(())
    }

    fn delete_path(&self, path: &str) -> io::Result<()> {
        if let Some(on_device) = DevicePath::parse(path) {
            let (session, object) = self.devices.resolve(&on_device, &CancelToken::none())?;
            session.delete(&object.id)?;
            self.devices.note_removed(&on_device);
            return Ok(());
        }
        if std::path::Path::new(path).is_dir() {
            DirectoryRemoval::remove_tree(path)
        } else {
            std::fs::remove_file(path)
        }
    }

    fn rename_device(&self, path: &str, new_name: &str) -> io::Result<()> {
        let on_device =
            DevicePath::parse(path).ok_or_else(|| io::Error::other("not a device path"))?;
        let (session, mut object) = self.devices.resolve(&on_device, &CancelToken::none())?;
        session.rename(&object.id, new_name)?;
        self.devices.note_removed(&on_device);
        object.name = new_name.to_string();
        if let Some(parent) = on_device.parent() {
            self.devices.note_added(&parent, object);
        }
        Ok(())
    }
}

fn join(folder: &str, name: &str) -> String {
    format!("{}\\{}", folder.trim_end_matches('\\'), name)
}

fn message_of(e: &io::Error) -> String {
    crate::DeviceGoneError::in_error(e)
        .map(|g| g.message.clone())
        .unwrap_or_else(|| e.to_string())
}

fn set_attributes(path: &str, hidden: bool) {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, SetFileAttributesW,
    };
    let wide: Vec<u16> = std::ffi::OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let attributes = if hidden {
        FILE_ATTRIBUTE_HIDDEN
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    // SAFETY: a NUL-terminated path alive for the call.
    let _ = unsafe { SetFileAttributesW(windows_core::PCWSTR(wide.as_ptr()), attributes) };
}

fn hide(path: &str) {
    set_attributes(path, true);
}

fn unhide(path: &str) {
    set_attributes(path, false);
}
