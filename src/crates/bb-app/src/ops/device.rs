//! A paste, drop or "send to other pane" with a phone on either side: planned by the ordinary planner
//! over the device probe, asked about through the ordinary conflicts dialog, queued and shown in the
//! ordinary transfer window, and written by `DeviceTransferExecutor`. What it does not do: offer an
//! elevated retry (the phone is no Windows ACL) or record an undo entry (nothing here could take it
//! back), which the status line's missing "Ctrl+Z" hint says.

use std::sync::Arc;

use bb_core::cancel::CancelToken;
use bb_core::transfer::{TransferEstimate, TransferMergeExpander, TransferProgress, TransferVerb};
use bb_devices::{DevicePath, DeviceTransferExecutor, DeviceTransferProbe};

use super::{RECYCLE_BIN, StatusThrottle, TransferTracker, count_text};
use crate::app::{Inner, lock};
use crate::ids::{AppError, AppResult, OpId};

/// What Windows refuses in a name, and what MTP devices refuse with it.
pub(crate) fn name_problem(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Some("A name is needed.".to_string());
    }
    if trimmed == "." || trimmed == ".." {
        return Some(format!("'{trimmed}' is not a name."));
    }
    if let Some(c) = trimmed.chars().find(|c| {
        c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    }) {
        return Some(format!("A name cannot contain '{c}'."));
    }
    None
}

impl Inner {
    /// Deletes objects on a device, for good: a device has no Recycle Bin, which the confirmation said.
    pub(crate) fn op_device_delete(self: &Arc<Self>, paths: Vec<String>) -> AppResult<OpId> {
        self.submit(
            "Delete",
            true,
            Box::new(move |inner, _op, cancel| {
                let mut deleted = 0usize;
                let mut failed: Vec<String> = Vec::new();
                let mut folders: Vec<String> = Vec::new();
                for (i, path) in paths.iter().enumerate() {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let name = bb_paths::file_name(path).to_string();
                    inner.set_active_status(format!(
                        "Deleting {} of {} \u{2014} {name}",
                        i + 1,
                        paths.len()
                    ));
                    let Some(on_device) = DevicePath::parse(path) else {
                        failed.push(format!("'{name}' is not on a device"));
                        continue;
                    };
                    let outcome = inner
                        .devices
                        .resolve(&on_device, &CancelToken::none())
                        .and_then(|(session, object)| session.delete(&object.id));
                    match outcome {
                        Ok(()) => {
                            deleted += 1;
                            inner.devices.note_removed(&on_device);
                        }
                        Err(e) => failed.push(format!("'{name}' \u{2014} {}", device_message(&e))),
                    }
                    if let Some(parent) = on_device.parent() {
                        folders.push(parent.to_string());
                    }
                }
                folders.dedup();
                inner.refresh_tabs_showing(&folders);
                let mut text = format!("Deleted {deleted} item(s) for good");
                if let Some(first) = failed.first() {
                    text.push_str(&format!(", {} failed \u{2014} {first}", failed.len()));
                }
                inner.set_final_status(text.clone());
                (failed.is_empty(), text)
            }),
        )
    }

    /// Renames one object on a device, in place.
    pub(crate) fn op_device_rename(
        self: &Arc<Self>,
        path: String,
        new_name: String,
    ) -> AppResult<OpId> {
        if let Some(problem) = name_problem(&new_name) {
            return Err(AppError::Invalid(problem));
        }
        let on_device = DevicePath::parse(&path)
            .ok_or_else(|| AppError::Invalid("That is not on a device.".into()))?;
        let new_name = new_name.trim().to_string();
        self.submit(
            "Rename",
            true,
            Box::new(move |inner, _op, _cancel| {
                let parent = on_device.parent();
                let renamed = parent.as_ref().map(|p| p.join(&new_name));
                let outcome = (|| -> std::io::Result<()> {
                    let cancel = CancelToken::none();
                    if let Some(target) = &renamed
                        && !bb_paths::fold_upper(on_device.name())
                            .eq(&bb_paths::fold_upper(&new_name))
                        && inner.devices.resolve(target, &cancel).is_ok()
                    {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::AlreadyExists,
                            format!("'{new_name}' is already there."),
                        ));
                    }
                    let (session, mut object) = inner.devices.resolve(&on_device, &cancel)?;
                    session.rename(&object.id, &new_name)?;
                    inner.devices.note_removed(&on_device);
                    object.name = new_name.clone();
                    if let Some(p) = &parent {
                        inner.devices.note_added(p, object);
                    }
                    Ok(())
                })();
                if let (Ok(()), Some(p), Some(r)) = (&outcome, &parent, &renamed) {
                    inner.select_after_refresh(&p.to_string(), &r.to_string());
                }
                if let Some(p) = &parent {
                    inner.refresh_tabs_showing(&[p.to_string()]);
                }
                let text = match outcome {
                    Ok(()) => format!("Renamed to '{new_name}'"),
                    Err(e) => format!(
                        "'{}' was not renamed \u{2014} {}",
                        on_device.name(),
                        device_message(&e)
                    ),
                };
                inner.set_final_status(text.clone());
                (!text.contains("was not renamed"), text)
            }),
        )
    }

    /// Makes a folder on a device, numbered when the name is taken.
    pub(crate) fn op_device_new_folder(
        self: &Arc<Self>,
        directory: String,
        name: String,
    ) -> AppResult<OpId> {
        if let Some(problem) = name_problem(&name) {
            return Err(AppError::Invalid(problem));
        }
        let folder = DevicePath::parse(&directory)
            .ok_or_else(|| AppError::Invalid("That is not on a device.".into()))?;
        if folder.is_device() {
            return Err(AppError::Invalid(
                "A folder goes inside one of the device's storages.".into(),
            ));
        }
        let name = name.trim().to_string();
        self.submit(
            "New",
            false,
            Box::new(move |inner, _op, _cancel| {
                let cancel = CancelToken::none();
                let outcome = (|| -> std::io::Result<String> {
                    let (session, parent) = inner.devices.resolve(&folder, &cancel)?;
                    let taken = |p: &str| {
                        DevicePath::parse(p)
                            .is_some_and(|d| inner.devices.resolve(&d, &cancel).is_ok())
                    };
                    let target = bb_paths::UniquePath::for_path(
                        &folder.join(&name).to_string(),
                        true,
                        taken,
                        |_| false,
                    );
                    let target_name = bb_paths::file_name(&target).to_string();
                    let made = session.create_folder(&parent.id, &target_name)?;
                    inner.devices.note_added(&folder, made);
                    Ok(target)
                })();
                if let Ok(created) = &outcome {
                    inner.select_after_refresh(&directory, created);
                }
                inner.refresh_tabs_showing(std::slice::from_ref(&directory));
                match outcome {
                    Ok(created) => (true, format!("Created '{}'", bb_paths::file_name(&created))),
                    Err(e) => {
                        let text =
                            format!("The folder was not made \u{2014} {}", device_message(&e));
                        inner.seams.notice.say(&text, "New");
                        (false, text)
                    }
                }
            }),
        )
    }
}

fn device_message(e: &std::io::Error) -> String {
    bb_devices::DeviceGoneError::in_error(e)
        .map(|g| g.message.clone())
        .unwrap_or_else(|| e.to_string())
}

/// Whether a transfer touches a phone or camera at either end.
pub(crate) fn device_involved(sources: &[String], destination: &str) -> bool {
    bb_paths::is_device_path(destination) || sources.iter().any(|s| bb_paths::is_device_path(s))
}

impl Inner {
    pub(super) fn run_device_transfer(
        self: &Arc<Self>,
        sources: &[String],
        destination: &str,
        verb: TransferVerb,
        paste: bool,
        cancel: &CancelToken,
    ) -> (bool, String) {
        let moving = verb == TransferVerb::Move;
        let into = bb_paths::file_name(destination.trim_end_matches(['\\', '/'])).to_string();
        self.set_active_status(format!("Reading what is in {into}\u{2026}"));
        let mut plan = self
            .transfer_planner(sources, destination)
            .plan(sources, destination, verb);
        if !plan.has_work() {
            let problem = plan.problems().first().map(|r| r.message.clone());
            let text = match (paste, problem) {
                (true, Some(m)) => format!("Nothing pasted \u{2014} {m}"),
                (true, None) => "Nothing to paste here".to_string(),
                (false, Some(m)) => m,
                (false, None) => {
                    "Nothing to move \u{2014} those items are already there.".to_string()
                }
            };
            self.set_status_where(destination, text.clone());
            return (false, text);
        }

        let mut resolutions = None;
        if !plan.conflicts().is_empty() {
            let expander = TransferMergeExpander::new(Box::new(DeviceTransferProbe::new(
                self.devices.clone(),
            )));
            match expander.expand(plan, cancel) {
                Ok(expanded) => plan = expanded,
                Err(_) => return (false, "cancelled".to_string()),
            }
            if !plan.conflicts().is_empty() {
                resolutions = self.seams.conflicts.ask(&plan);
                if resolutions.is_none() {
                    self.set_active_status("Cancelled \u{2014} nothing was moved.");
                    return (false, "cancelled".to_string());
                }
            }
        }

        let total = plan.transfers.len();
        let doing = if moving { "Moving" } else { "Copying" };
        self.set_active_status(format!("{doing} {} item(s)", count_text(total)));
        let executor = DeviceTransferExecutor::new(self.devices.clone(), &*RECYCLE_BIN);
        let (bytes, files) = executor.known_bytes(&plan);
        self.tracker_begin(TransferTracker::for_plan(
            &plan,
            TransferEstimate::new(bytes, files, false),
        ));
        let me = self.clone();
        let throttle = StatusThrottle::default();
        let mut on_progress = move |p: TransferProgress| {
            me.tracker_apply(&p);
            if !p.current_name.is_empty() && throttle.due() {
                me.set_active_status(format!(
                    "{doing} {} of {} \u{2014} {}",
                    p.done + 1,
                    p.total,
                    p.current_name
                ));
            }
            *lock(&me.transfer_progress) = Some(p);
        };
        let outcome = executor.execute(
            &plan,
            resolutions.as_ref(),
            cancel,
            Some(&mut on_progress),
            Some(&self.gate),
        );

        let mut directories: Vec<String> = outcome
            .completed
            .iter()
            .filter_map(|c| bb_core::rename::paths::directory_name(&c.source_path))
            .collect();
        directories.push(plan.destination_directory.clone());
        directories.sort_by_key(|d| d.to_uppercase());
        directories.dedup_by_key(|d| d.to_uppercase());
        self.refresh_tabs_showing(&directories);

        let past = if moving { "Moved" } else { "Copied" };
        let mut text = if outcome.cancelled {
            format!(
                "{} cancelled \u{2014} {} of {} item(s) {}",
                if moving { "Move" } else { "Copy" },
                outcome.completed.len(),
                total,
                past.to_lowercase()
            )
        } else {
            format!("{past} {} item(s)", outcome.completed.len())
        };
        if !outcome.skipped.is_empty() {
            text.push_str(&format!(", skipped {}", outcome.skipped.len()));
        }
        if let Some(first) = outcome.failed.first() {
            text.push_str(&format!(
                ", {} failed \u{2014} {}",
                outcome.failed.len(),
                first.message
            ));
        }
        self.set_final_status(text.clone());
        (outcome.failed.is_empty() && !outcome.cancelled, text)
    }
}
