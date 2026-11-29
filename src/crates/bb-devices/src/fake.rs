//! Devices held in memory: what the tests and a scripted harness run browse, so neither ever touches
//! whatever is plugged into the machine. Each one can be unplugged mid-run and told it cannot move.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use bb_base::FileTime;
use bb_base::cancel::CancelToken;
use bb_base::devices::DevicePath;

use crate::model::{DeviceGoneError, DeviceInfo, DeviceObject};
use crate::session::{DeviceSession, DeviceSource};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
pub struct FakeDevices {
    devices: Mutex<Vec<(DeviceInfo, Arc<FakeDevice>)>>,
    listener: Mutex<Option<crate::session::ChangeListener>>,
}

impl FakeDevices {
    pub fn new() -> FakeDevices {
        FakeDevices::default()
    }

    /// Plugs in a device with one storage, "Internal shared storage".
    pub fn add(&self, name: &str, pnp_id: &str) -> Arc<FakeDevice> {
        let info = DeviceInfo {
            key: DevicePath::key_for(pnp_id),
            pnp_id: pnp_id.to_string(),
            name: name.to_string(),
        };
        let device = Arc::new(FakeDevice::new(&info.key));
        device.add_storage("Internal shared storage");
        lock(&self.devices).push((info, device.clone()));
        device
    }

    /// Takes a device away: every call on it fails as an unplugged device's would.
    pub fn unplug(&self, key: &str) {
        let mut devices = lock(&self.devices);
        for (_, d) in devices.iter().filter(|(i, _)| i.key == key) {
            d.gone.store(true, Ordering::Relaxed);
        }
        devices.retain(|(i, _)| i.key != key);
    }

    /// Says, as a phone does when a photo is taken, that something on the device changed.
    pub fn announce(&self, key: &str) {
        let listener = lock(&self.listener).clone();
        if let Some(listener) = listener {
            listener(key);
        }
    }

    pub fn device(&self, key: &str) -> Option<Arc<FakeDevice>> {
        lock(&self.devices)
            .iter()
            .find(|(i, _)| i.key == key)
            .map(|(_, d)| d.clone())
    }
}

impl DeviceSource for FakeDevices {
    fn devices(&self) -> Vec<DeviceInfo> {
        lock(&self.devices).iter().map(|(i, _)| i.clone()).collect()
    }

    fn session(&self, key: &str) -> io::Result<Arc<dyn DeviceSession>> {
        self.device(key)
            .map(|d| d as Arc<dyn DeviceSession>)
            .ok_or_else(|| DeviceGoneError::error(key, "That device is not connected."))
    }

    fn forget(&self, _key: &str) {}

    fn on_change(&self, listener: crate::session::ChangeListener) {
        *lock(&self.listener) = Some(listener);
    }
}

#[derive(Clone)]
struct FakeObject {
    parent: String,
    name: String,
    is_folder: bool,
    is_storage: bool,
    data: Vec<u8>,
    modified: FileTime,
    thumbnail: Option<Vec<u8>>,
}

pub struct FakeDevice {
    key: String,
    objects: Mutex<HashMap<String, FakeObject>>,
    next_id: Mutex<u64>,
    gone: AtomicBool,
    /// Whether `move_to` works, or answers `Unsupported` as many devices do.
    pub can_move: AtomicBool,
    /// Every call made, in order (`children o3`, `thumbnail o7`...), for tests of what was asked.
    pub calls: Mutex<Vec<String>>,
}

impl FakeDevice {
    fn new(key: &str) -> FakeDevice {
        FakeDevice {
            key: key.to_string(),
            objects: Mutex::new(HashMap::new()),
            next_id: Mutex::new(0),
            gone: AtomicBool::new(false),
            can_move: AtomicBool::new(true),
            calls: Mutex::new(Vec::new()),
        }
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    fn insert(&self, object: FakeObject) -> String {
        let mut next = lock(&self.next_id);
        *next += 1;
        let id = format!("o{next}");
        lock(&self.objects).insert(id.clone(), object);
        id
    }

    pub fn add_storage(&self, name: &str) -> String {
        self.insert(FakeObject {
            parent: String::new(),
            name: name.to_string(),
            is_folder: true,
            is_storage: true,
            data: Vec::new(),
            modified: FileTime::UNKNOWN,
            thumbnail: None,
        })
    }

    /// Makes the folders of `path` ("Internal shared storage/DCIM/Camera") that are missing; its id.
    pub fn mkdirs(&self, path: &str) -> String {
        let mut parent = String::new();
        for part in path.split(['/', '\\']).filter(|p| !p.is_empty()) {
            parent = match self.child_named(&parent, part) {
                Some(id) => id,
                None => self.insert(FakeObject {
                    parent: parent.clone(),
                    name: part.to_string(),
                    is_folder: true,
                    is_storage: false,
                    data: Vec::new(),
                    modified: FileTime::UNKNOWN,
                    thumbnail: None,
                }),
            };
        }
        parent
    }

    /// Writes a file at `path`, making its folders; its id.
    pub fn put(&self, path: &str, data: &[u8], modified: FileTime) -> String {
        let (dir, name) = bb_paths::split_last(path);
        let parent = self.mkdirs(dir);
        self.insert(FakeObject {
            parent,
            name: name.to_string(),
            is_folder: false,
            is_storage: false,
            data: data.to_vec(),
            modified,
            thumbnail: None,
        })
    }

    pub fn set_thumbnail(&self, id: &str, bytes: &[u8]) {
        if let Some(o) = lock(&self.objects).get_mut(id) {
            o.thumbnail = Some(bytes.to_vec());
        }
    }

    /// The id at `path`, or None.
    pub fn find(&self, path: &str) -> Option<String> {
        let mut at = String::new();
        for part in path.split(['/', '\\']).filter(|p| !p.is_empty()) {
            at = self.child_named(&at, part)?;
        }
        Some(at)
    }

    /// A file's bytes, by path.
    pub fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        let id = self.find(path)?;
        lock(&self.objects).get(&id).map(|o| o.data.clone())
    }

    /// The names in a folder, sorted.
    pub fn names(&self, path: &str) -> Vec<String> {
        let Some(id) = self.find(path) else {
            return Vec::new();
        };
        let mut names: Vec<String> = lock(&self.objects)
            .values()
            .filter(|o| o.parent == id && !o.is_storage)
            .map(|o| o.name.clone())
            .collect();
        names.sort();
        names
    }

    fn child_named(&self, parent: &str, name: &str) -> Option<String> {
        lock(&self.objects)
            .iter()
            .find(|(_, o)| o.parent == parent && o.name == name)
            .map(|(id, _)| id.clone())
    }

    fn log(&self, call: String) {
        lock(&self.calls).push(call);
    }

    fn alive(&self) -> io::Result<()> {
        if self.gone.load(Ordering::Relaxed) {
            return Err(DeviceGoneError::error(
                &self.key,
                "The device was unplugged.",
            ));
        }
        Ok(())
    }

    fn object(&self, id: &str) -> io::Result<FakeObject> {
        lock(&self.objects)
            .get(id)
            .cloned()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    }

    fn as_object(id: &str, o: &FakeObject) -> DeviceObject {
        DeviceObject {
            id: id.to_string(),
            persistent_id: format!("p-{id}"),
            name: o.name.clone(),
            is_folder: o.is_folder,
            size: if o.is_folder { -1 } else { o.data.len() as i64 },
            modified: o.modified,
        }
    }
}

impl DeviceSession for FakeDevice {
    fn storages(&self) -> io::Result<Vec<DeviceObject>> {
        self.alive()?;
        self.log("storages".into());
        let objects = lock(&self.objects);
        let mut out: Vec<DeviceObject> = objects
            .iter()
            .filter(|(_, o)| o.is_storage)
            .map(|(id, o)| Self::as_object(id, o))
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    fn children(&self, parent_id: &str, _cancel: &CancelToken) -> io::Result<Vec<DeviceObject>> {
        self.alive()?;
        self.log(format!("children {parent_id}"));
        let objects = lock(&self.objects);
        if !objects.contains_key(parent_id) {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        let mut out: Vec<DeviceObject> = objects
            .iter()
            .filter(|(_, o)| o.parent == parent_id)
            .map(|(id, o)| Self::as_object(id, o))
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    fn read(
        &self,
        id: &str,
        limit: Option<u64>,
        sink: &mut dyn FnMut(&[u8]) -> io::Result<()>,
        cancel: &CancelToken,
    ) -> io::Result<u64> {
        self.alive()?;
        self.log(format!("read {id}"));
        let data = self.object(id)?.data;
        let end = limit.map_or(data.len(), |l| data.len().min(l as usize));
        let mut sent = 0;
        for chunk in data[..end].chunks(64 << 10) {
            if cancel.is_cancelled() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled."));
            }
            self.alive()?;
            sink(chunk)?;
            sent += chunk.len() as u64;
        }
        Ok(sent)
    }

    fn thumbnail(&self, id: &str) -> io::Result<Option<Vec<u8>>> {
        self.alive()?;
        self.log(format!("thumbnail {id}"));
        Ok(self.object(id)?.thumbnail)
    }

    fn create_folder(&self, parent_id: &str, name: &str) -> io::Result<DeviceObject> {
        self.alive()?;
        self.log(format!("create_folder {parent_id} {name}"));
        self.object(parent_id)?;
        let object = FakeObject {
            parent: parent_id.to_string(),
            name: name.to_string(),
            is_folder: true,
            is_storage: false,
            data: Vec::new(),
            modified: FileTime::UNKNOWN,
            thumbnail: None,
        };
        let id = self.insert(object.clone());
        Ok(Self::as_object(&id, &object))
    }

    fn upload(
        &self,
        parent_id: &str,
        name: &str,
        size: u64,
        modified: FileTime,
        source: &mut dyn io::Read,
        progress: &mut dyn FnMut(u64) -> bool,
        cancel: &CancelToken,
    ) -> io::Result<DeviceObject> {
        self.alive()?;
        self.log(format!("upload {parent_id} {name}"));
        self.object(parent_id)?;
        let mut data = Vec::new();
        let mut buffer = vec![0u8; 64 << 10];
        loop {
            if cancel.is_cancelled() || !progress(data.len() as u64) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled."));
            }
            self.alive()?;
            let n = source.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            data.extend_from_slice(&buffer[..n]);
        }
        if data.len() as u64 != size {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "The copy stopped.",
            ));
        }
        progress(size);
        let object = FakeObject {
            parent: parent_id.to_string(),
            name: name.to_string(),
            is_folder: false,
            is_storage: false,
            data,
            modified,
            thumbnail: None,
        };
        let id = self.insert(object.clone());
        Ok(Self::as_object(&id, &object))
    }

    fn delete(&self, id: &str) -> io::Result<()> {
        self.alive()?;
        self.log(format!("delete {id}"));
        let mut objects = lock(&self.objects);
        if !objects.contains_key(id) {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        let mut doomed = vec![id.to_string()];
        let mut i = 0;
        while i < doomed.len() {
            let parent = doomed[i].clone();
            doomed.extend(
                objects
                    .iter()
                    .filter(|(_, o)| o.parent == parent)
                    .map(|(k, _)| k.clone()),
            );
            i += 1;
        }
        for k in doomed {
            objects.remove(&k);
        }
        Ok(())
    }

    fn rename(&self, id: &str, new_name: &str) -> io::Result<()> {
        self.alive()?;
        self.log(format!("rename {id} {new_name}"));
        let mut objects = lock(&self.objects);
        let parent = objects
            .get(id)
            .map(|o| o.parent.clone())
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        if objects
            .iter()
            .any(|(k, o)| k != id && o.parent == parent && o.name == new_name)
        {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        if let Some(o) = objects.get_mut(id) {
            o.name = new_name.to_string();
        }
        Ok(())
    }

    fn move_to(&self, id: &str, new_parent_id: &str) -> io::Result<()> {
        self.alive()?;
        self.log(format!("move_to {id} {new_parent_id}"));
        if !self.can_move.load(Ordering::Relaxed) {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        let mut objects = lock(&self.objects);
        if !objects.contains_key(new_parent_id) {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        let o = objects
            .get_mut(id)
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        o.parent = new_parent_id.to_string();
        Ok(())
    }
}
