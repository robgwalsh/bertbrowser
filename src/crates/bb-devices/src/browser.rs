//! Paths to objects. MTP knows an object by an id its session hands out, never by a path, so every
//! path is walked from the device down through listings. **Each folder's listing is cached**: a walk
//! to `DCIM\Camera` asks the device about each level once, and after that a thumbnail or a preview
//! of a row costs no listing at all. A listing the user asks for (navigating, F5) is always read
//! fresh, and refreshes the cache on the way.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

use bb_base::cancel::CancelToken;
use bb_base::devices::DevicePath;

use crate::model::{DeviceGoneError, DeviceInfo, DeviceObject};
use crate::session::{DeviceSession, DeviceSource};

/// The id the device itself stands under; its children are the storages.
const DEVICE_OBJECT_ID: &str = "";

pub struct Devices {
    source: Arc<dyn DeviceSource>,
    /// key -> friendly name, as of the last [`Devices::devices`].
    names: Mutex<HashMap<String, String>>,
    /// Canonical device path -> its children, names already made unique.
    listings: Mutex<HashMap<String, Arc<Vec<DeviceObject>>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn cache_key(path: &DevicePath) -> String {
    bb_paths::fold_upper(&path.to_string())
}

impl Devices {
    pub fn new(source: Arc<dyn DeviceSource>) -> Devices {
        Devices {
            source,
            names: Mutex::new(HashMap::new()),
            listings: Mutex::new(HashMap::new()),
        }
    }

    /// The connected devices, read now. A device that was here before and is not now loses its
    /// session and its cached listings.
    pub fn devices(&self) -> Vec<DeviceInfo> {
        let found = self.source.devices();
        let gone: Vec<String> = {
            let mut names = lock(&self.names);
            let gone = names
                .keys()
                .filter(|k| !found.iter().any(|d| &d.key == *k))
                .cloned()
                .collect();
            names.clear();
            for d in &found {
                names.insert(d.key.clone(), d.name.clone());
            }
            gone
        };
        for key in gone {
            self.forget(&key);
        }
        found
    }

    /// The friendly name of a device seen by the last [`Devices::devices`].
    pub fn name_of(&self, key: &str) -> Option<String> {
        lock(&self.names).get(key).cloned()
    }

    /// Drops everything known about a device.
    pub fn forget(&self, key: &str) {
        self.source.forget(key);
        self.invalidate(&DevicePath::new(key, Vec::new()));
    }

    /// Forgets the cached listing of `path` and of everything below it: after a write there, or F5.
    pub fn invalidate(&self, path: &DevicePath) {
        let key = cache_key(path);
        let below = format!("{key}\\");
        lock(&self.listings).retain(|k, _| k != &key && !k.starts_with(&below));
    }

    fn session(&self, key: &str) -> io::Result<Arc<dyn DeviceSession>> {
        self.source.session(key)
    }

    /// Records an object this app just made in `folder`, so the next question about that folder is
    /// answered without listing it again (a copy of five hundred photos asks about each name).
    pub fn note_added(&self, folder: &DevicePath, object: DeviceObject) {
        if let Some(listing) = lock(&self.listings).get_mut(&cache_key(folder)) {
            let mut items = (**listing).clone();
            items.retain(|o| o.id != object.id);
            items.push(object);
            *listing = Arc::new(items);
        }
    }

    /// Records that the object at `path` is gone (deleted, moved, renamed away).
    pub fn note_removed(&self, path: &DevicePath) {
        self.invalidate(path);
        let Some(parent) = path.parent() else { return };
        if let Some(listing) = lock(&self.listings).get_mut(&cache_key(&parent)) {
            let mut items = (**listing).clone();
            items.retain(|o| bb_paths::fold_upper(&o.name) != bb_paths::fold_upper(path.name()));
            *listing = Arc::new(items);
        }
    }

    /// The object a path names, from the listings already read: never asks the device, so the UI
    /// thread may call it. None when its folder has not been listed (or it is a storage or device).
    pub fn cached(&self, path: &DevicePath) -> Option<DeviceObject> {
        let parent = path.parent()?;
        let listings = lock(&self.listings);
        find(listings.get(&cache_key(&parent))?, path.name()).cloned()
    }

    /// Reads a folder's children from the device now, and caches them.
    pub fn list(
        &self,
        path: &DevicePath,
        cancel: &CancelToken,
    ) -> io::Result<Arc<Vec<DeviceObject>>> {
        let (session, object) = self.resolve(path, cancel)?;
        if !object.is_folder {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!("\"{}\" is a file, not a folder.", object.name),
            ));
        }
        self.fetch(&*session, path, &object, cancel)
    }

    /// The object a path names, and the session it belongs to. Walks down from the device through
    /// cached listings, reading a level only when it has none or the name is not in it.
    pub fn resolve(
        &self,
        path: &DevicePath,
        cancel: &CancelToken,
    ) -> io::Result<(Arc<dyn DeviceSession>, DeviceObject)> {
        // A device not seen yet (a tab restored onto it, a typed path): read the list now, so its
        // name is known by the time the listing lands. This runs on a worker, never the UI thread.
        if self.name_of(&path.key).is_none() {
            self.devices();
        }
        let session = self.session(&path.key)?;
        let name = self.name_of(&path.key).unwrap_or_default();
        let mut object = DeviceObject::folder(DEVICE_OBJECT_ID, &name);
        let mut at = DevicePath::new(&path.key, Vec::new());
        for segment in &path.segments {
            if !object.is_folder {
                return Err(not_found(path));
            }
            let cached = lock(&self.listings).get(&cache_key(&at)).cloned();
            let found = match cached.as_deref().and_then(|c| find(c, segment)) {
                Some(hit) => hit.clone(),
                None => {
                    let fresh = self.fetch(&*session, &at, &object, cancel)?;
                    find(&fresh, segment)
                        .cloned()
                        .ok_or_else(|| not_found(path))?
                }
            };
            at = at.join(&found.name);
            object = found;
        }
        Ok((session, object))
    }

    fn fetch(
        &self,
        session: &dyn DeviceSession,
        path: &DevicePath,
        object: &DeviceObject,
        cancel: &CancelToken,
    ) -> io::Result<Arc<Vec<DeviceObject>>> {
        let raw = if path.is_device() {
            session.storages()
        } else {
            session.children(&object.id, cancel)
        };
        let raw = match raw {
            Ok(raw) => raw,
            Err(e) => {
                if DeviceGoneError::in_error(&e).is_some() {
                    self.forget(&path.key);
                }
                return Err(e);
            }
        };
        let listing = Arc::new(unique_names(raw));
        lock(&self.listings).insert(cache_key(path), listing.clone());
        Ok(listing)
    }
}

/// The object called `name`: the exact name first, then one differing only in case (a device's
/// storage is usually case-insensitive, and a typed path may not match the listing's casing).
fn find<'a>(listing: &'a [DeviceObject], name: &str) -> Option<&'a DeviceObject> {
    listing.iter().find(|o| o.name == name).or_else(|| {
        listing
            .iter()
            .find(|o| bb_paths::fold_upper_cmp(&o.name, name).is_eq())
    })
}

/// MTP lets two objects in one folder share a name (a camera may); a path cannot. The second is
/// listed as `name (2).ext`, and that is the name its path uses.
fn unique_names(mut raw: Vec<DeviceObject>) -> Vec<DeviceObject> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for object in raw.iter_mut() {
        if seen.insert(bb_paths::fold_upper(&object.name)) {
            continue;
        }
        let (stem, ext) = match object.name.rfind('.') {
            Some(dot) if dot > 0 && !object.is_folder => (
                object.name[..dot].to_string(),
                object.name[dot..].to_string(),
            ),
            _ => (object.name.clone(), String::new()),
        };
        let mut n = 2;
        loop {
            let candidate = format!("{stem} ({n}){ext}");
            if seen.insert(bb_paths::fold_upper(&candidate)) {
                object.name = candidate;
                break;
            }
            n += 1;
        }
    }
    raw
}

fn not_found(path: &DevicePath) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("\"{}\" is not on the device any more.", path.name()),
    )
}
