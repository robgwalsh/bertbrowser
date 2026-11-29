//! Phones and cameras in the app: their names where a path would show a key, the device list the
//! folder tree shows, and opening a file that lives on one. The listing itself is `bb-devices`'
//! decorator under `Inner.fs`; nothing here reads a folder.

use std::sync::Arc;

use bb_core::cancel::CancelToken;
use bb_devices::{DeviceGoneError, DevicePath, is_device_path};
use serde_json::{Value, json};

use crate::app::{Inner, lock};
use crate::browse::rows::Row;
use crate::ids::TabId;

/// Where a device file is copied to be opened: one folder per device under the user's temp folder,
/// emptied when the app starts and when it closes.
pub(crate) fn open_copies_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("bertbrowser-device")
}

/// Removes the copies opened from devices. What another program still holds open stays.
pub(crate) fn clear_open_copies() {
    let dir = open_copies_dir();
    if dir.is_dir() {
        let _ = bb_core::fs::DirectoryRemoval::remove_tree(&dir.to_string_lossy());
    }
}

impl Inner {
    /// The device's name for a path that is a device's own root, `::mtp\<key>`; None for anything
    /// else (a storage or folder is named by its last segment, as on disk).
    pub(crate) fn device_root_name(&self, path: &str) -> Option<String> {
        let parsed = DevicePath::parse(path)?;
        if !parsed.is_device() {
            return None;
        }
        Some(
            self.devices
                .name_of(&parsed.key)
                .unwrap_or_else(|| "Device".to_string()),
        )
    }

    /// The tab title: a device's name rather than its key.
    pub(crate) fn title_of(&self, path: &str) -> String {
        self.device_root_name(path)
            .unwrap_or_else(|| crate::browse::tabs::tab_title(path))
    }

    /// The breadcrumb, with a device's crumb named rather than keyed.
    pub(crate) fn crumbs_of(&self, path: &str) -> Vec<crate::browse::tabs::Crumb> {
        let mut crumbs = crate::browse::tabs::breadcrumb(path);
        if let Some(first) = crumbs.first_mut()
            && let Some(name) = self.device_root_name(&first.full_path)
        {
            first.name = name;
        }
        crumbs
    }

    /// What an empty device listing means: a device that shows no storage is locked or charging only.
    pub(crate) fn device_empty_message(&self, path: &str) -> Option<String> {
        let parsed = DevicePath::parse(path)?;
        let name = self.devices.name_of(&parsed.key)?;
        parsed.is_device().then(|| {
            format!("Unlock {name} and choose \u{201c}File transfer\u{201d} to see its files.")
        })
    }

    /// Reads the connected devices and each one's storages, which the folder tree shows under them.
    /// Blocks (a waking device takes seconds); called off the UI thread.
    pub(crate) fn read_devices(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for d in self.devices.devices() {
            let root = DevicePath::new(&d.key, Vec::new());
            let (storages, locked) = match self.devices.list(&root, &CancelToken::none()) {
                Ok(s) => (
                    s.iter()
                        .map(|s| json!({ "name": s.name, "path": root.join(&s.name).to_string() }))
                        .collect::<Vec<_>>(),
                    s.is_empty(),
                ),
                Err(_) => (Vec::new(), true),
            };
            out.push(json!({
                "name": d.name,
                "key": d.key,
                "path": root.to_string(),
                "explorer": bb_devices::wpd::shell_path(&d.pnp_id),
                "storages": storages,
                "locked": locked,
            }));
        }
        out
    }

    /// A device said something on it changed (a photo just taken, a file another app wrote). It says
    /// so in bursts, so the tabs showing a device merge their listing once it has been quiet half a
    /// second: a merge, as a folder's watcher does, so the selection and the scroll survive it.
    pub(crate) fn device_contents_changed(self: &Arc<Self>) {
        use std::sync::atomic::Ordering;
        if self
            .extra
            .device_change_pending
            .swap(true, Ordering::SeqCst)
        {
            return;
        }
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("device change".into())
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(500));
                let Some(inner) = weak.upgrade() else { return };
                inner
                    .extra
                    .device_change_pending
                    .store(false, Ordering::SeqCst);
                let showing: Vec<TabId> = inner
                    .all_tabs()
                    .into_iter()
                    .filter(|(_, cell)| is_device_path(&lock(cell).path))
                    .map(|(id, _)| id)
                    .collect();
                for tab in showing {
                    inner.schedule(move |inner| inner.merge_directory(tab));
                }
            });
    }

    /// The host heard a device arrive or leave: the list is read again, and every tab showing a
    /// device reloads, so one that went away says so and one that came back shows its files.
    pub(crate) fn devices_changed(self: &Arc<Self>) {
        let showing: Vec<TabId> = self
            .all_tabs()
            .into_iter()
            .filter(|(_, cell)| is_device_path(&lock(cell).path))
            .map(|(id, _)| id)
            .collect();
        for tab in showing {
            self.refresh_view(tab);
        }
    }

    /// Opens a file on a device: copies it into a temporary folder and hands the copy to whatever owns
    /// its extension. The status line says the copy is what opened, since saving it changes nothing
    /// on the device.
    pub(crate) fn open_device_file(self: &Arc<Self>, tab: TabId, row: &Row) {
        let source = row.full_path().into_owned();
        let name = row.name.to_string();
        self.set_status(tab, format!("Copying {name} from the device\u{2026}"));
        self.schedule(move |inner| {
            let outcome = (|| -> std::io::Result<std::path::PathBuf> {
                let path = DevicePath::parse(&source)
                    .ok_or_else(|| std::io::Error::other("not a device path"))?;
                let (session, object) = inner.devices.resolve(&path, &CancelToken::none())?;
                let dir = open_copies_dir().join(&path.key);
                std::fs::create_dir_all(&dir)?;
                let target = dir.join(windows_safe_name(&object.name));
                let mut file = std::fs::File::create(&target)?;
                session.read(
                    &object.id,
                    None,
                    &mut |chunk| std::io::Write::write_all(&mut file, chunk),
                    &CancelToken::none(),
                )?;
                Ok(target)
            })();
            match outcome {
                Ok(copy) => match inner.seams.launcher.launch(&copy.to_string_lossy(), false) {
                    Ok(()) => inner.set_status(
                        tab,
                        format!("Opened a copy of {name}; changes to it stay on this PC."),
                    ),
                    Err(why) => {
                        inner.set_status(tab, format!("{name} was not launched \u{2014} {why}"))
                    }
                },
                Err(e) => {
                    let why = DeviceGoneError::in_error(&e)
                        .map(|g| g.message.clone())
                        .unwrap_or_else(|| e.to_string());
                    inner.set_status(tab, format!("{name} could not be copied \u{2014} {why}"));
                }
            }
        });
    }
}

/// A device's name for a file as Windows will take it: what a disk refuses in a name becomes `_`.
fn windows_safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        "file".to_string()
    } else {
        trimmed.to_string()
    }
}

/// A small BMP of one colour: the canned phone's photos and their thumbnails. WIC goes by the bytes,
/// not the name, so a `.jpg` holding one decodes as what it is.
pub(crate) fn solid_bmp(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let row = (width * 3).div_ceil(4) * 4;
    let pixels = row * height;
    let mut out = Vec::with_capacity(54 + pixels as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + pixels).to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for _ in 0..height {
        for _ in 0..width {
            out.extend_from_slice(&[rgb[2], rgb[1], rgb[0]]);
        }
        out.extend(std::iter::repeat_n(0u8, (row - width * 3) as usize));
    }
    out
}
