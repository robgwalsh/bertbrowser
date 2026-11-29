//! The real devices, through Windows Portable Devices.
//!
//! Each device gets **two connections on two actor threads**: an interactive one (listings, previews,
//! thumbnails, renames) and a bulk one, started on first use, that carries file copies. MTP
//! interleaves the two connections' commands, so a four-gigabyte copy off the phone does not stop the
//! folder from browsing. A device that stops answering is marked broken and its next use opens fresh
//! connections; the old threads are left to finish on their own, as a stuck COM call must never hang
//! anything else.

mod actor;
mod connection;
mod props;

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bb_base::FileTime;
use bb_base::cancel::CancelToken;
use bb_base::devices::DevicePath;
use windows::Win32::Devices::PortableDevices::{IPortableDeviceManager, PortableDeviceManager};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows_core::{HSTRING, PWSTR};

use self::actor::{Actor, Lane};
use self::connection::CHUNK;
use crate::model::{DeviceGoneError, DeviceInfo, DeviceObject};
use crate::session::{DeviceSession, DeviceSource};

/// How long the device list may take: a waking device can hold it up for seconds.
const ENUMERATE_DEADLINE: Duration = Duration::from_secs(5);
/// A folder of thousands of photos is one bulk read, and a slow phone takes a while over it.
const LISTING_DEADLINE: Duration = Duration::from_secs(90);
/// Anything else that is one round trip: a rename, a delete, a thumbnail.
const CALL_DEADLINE: Duration = Duration::from_secs(30);
/// How long a copy may go without a chunk moving before it gives up.
const STALL_DEADLINE: Duration = Duration::from_secs(30);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The shell's parsing name for a device, which Explorer opens: This PC's CLSID, then the PnP id.
pub fn shell_path(pnp_id: &str) -> String {
    format!("::{{20D04FE0-3AEA-1069-A2D8-08002B30309D}}\\{pnp_id}")
}

#[derive(Default)]
pub struct WpdDevices {
    known: Mutex<HashMap<String, DeviceInfo>>,
    sessions: Mutex<HashMap<String, Arc<WpdSession>>>,
    listener: Mutex<Option<crate::session::ChangeListener>>,
}

impl WpdDevices {
    pub fn new() -> WpdDevices {
        WpdDevices::default()
    }
}

impl DeviceSource for WpdDevices {
    fn devices(&self) -> Vec<DeviceInfo> {
        let (tx, rx) = mpsc::channel();
        let started = std::thread::Builder::new()
            .name("portable devices".into())
            .spawn(move || {
                let _ = tx.send(enumerate());
            });
        if started.is_err() {
            return Vec::new();
        }
        let Ok(Ok(found)) = rx.recv_timeout(ENUMERATE_DEADLINE) else {
            return Vec::new();
        };
        let mut known = lock(&self.known);
        known.clear();
        for d in &found {
            known.insert(d.key.clone(), d.clone());
        }
        lock(&self.sessions).retain(|k, _| known.contains_key(k));
        found
    }

    fn session(&self, key: &str) -> io::Result<Arc<dyn DeviceSession>> {
        if let Some(s) = lock(&self.sessions).get(key)
            && !s.broken.load(Ordering::Relaxed)
        {
            return Ok(s.clone());
        }
        let mut info = lock(&self.known).get(key).cloned();
        if info.is_none() {
            self.devices();
            info = lock(&self.known).get(key).cloned();
        }
        let info =
            info.ok_or_else(|| DeviceGoneError::error(key, "That device is not connected."))?;
        let changed = lock(&self.listener).clone().map(|listener| {
            let key = key.to_string();
            Arc::new(move || listener(&key)) as Arc<dyn Fn() + Send + Sync>
        });
        let session = Arc::new(WpdSession::start(info, changed)?);
        lock(&self.sessions).insert(key.to_string(), session.clone());
        Ok(session)
    }

    fn forget(&self, key: &str) {
        lock(&self.sessions).remove(key);
    }

    fn on_change(&self, listener: crate::session::ChangeListener) {
        *lock(&self.listener) = Some(listener);
    }
}

fn enumerate() -> io::Result<Vec<DeviceInfo>> {
    // SAFETY: COM on a thread of its own for the duration; every string is read once and freed.
    unsafe {
        let joined = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let found = (|| -> io::Result<Vec<DeviceInfo>> {
            let manager: IPortableDeviceManager =
                CoCreateInstance(&PortableDeviceManager, None, CLSCTX_INPROC_SERVER)
                    .map_err(props::com)?;
            // The manager caches its list; a phone plugged in since would not be in it.
            let _ = manager.RefreshDeviceList();
            let mut count = 0u32;
            manager
                .GetDevices(std::ptr::null_mut(), &mut count)
                .map_err(props::com)?;
            let mut ids = vec![PWSTR::null(); count as usize];
            if count > 0 {
                manager
                    .GetDevices(ids.as_mut_ptr(), &mut count)
                    .map_err(props::com)?;
            }
            let mut out = Vec::new();
            for p in ids.into_iter().take(count as usize) {
                let pnp_id = props::take_pwstr(p);
                // A USB stick or card reader also appears here, through the WPD file-system bus; it
                // has a drive letter and is browsed as one.
                if pnp_id.to_ascii_lowercase().contains("wpdbusenum") {
                    continue;
                }
                let name = friendly_name(&manager, &pnp_id).unwrap_or_else(|| "Device".into());
                out.push(DeviceInfo {
                    key: DevicePath::key_for(&pnp_id),
                    pnp_id,
                    name,
                });
            }
            Ok(out)
        })();
        if joined {
            CoUninitialize();
        }
        found
    }
}

/// SAFETY: call with COM initialised on this thread.
unsafe fn friendly_name(manager: &IPortableDeviceManager, pnp_id: &str) -> Option<String> {
    let id = HSTRING::from(pnp_id);
    let mut len = 0u32;
    // SAFETY: the first call only reports the length; the second fills a buffer of that length.
    unsafe {
        manager
            .GetDeviceFriendlyName(&id, PWSTR::null(), &mut len)
            .ok()?;
        let mut buffer = vec![0u16; len as usize + 1];
        manager
            .GetDeviceFriendlyName(&id, PWSTR(buffer.as_mut_ptr()), &mut len)
            .ok()?;
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..end])).filter(|s| !s.trim().is_empty())
    }
}

pub struct WpdSession {
    info: DeviceInfo,
    interactive: Actor,
    bulk: Mutex<Option<Arc<Actor>>>,
    broken: AtomicBool,
}

impl WpdSession {
    fn start(
        info: DeviceInfo,
        changed: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> io::Result<WpdSession> {
        let interactive = Actor::start(&format!("{} (browse)", info.name), &info.pnp_id, changed)?;
        Ok(WpdSession {
            info,
            interactive,
            bulk: Mutex::new(None),
            broken: AtomicBool::new(false),
        })
    }

    fn bulk(&self) -> io::Result<Arc<Actor>> {
        let mut slot = lock(&self.bulk);
        if let Some(a) = slot.as_ref() {
            return Ok(a.clone());
        }
        let actor = Arc::new(Actor::start(
            &format!("{} (copy)", self.info.name),
            &self.info.pnp_id,
            None,
        )?);
        *slot = Some(actor.clone());
        Ok(actor)
    }

    /// A device that went away or stopped answering is gone to every caller, and this session is
    /// not used again.
    fn checked<T>(&self, result: io::Result<T>) -> io::Result<T> {
        result.map_err(|e| match e.kind() {
            io::ErrorKind::NotConnected | io::ErrorKind::TimedOut => {
                self.broken.store(true, Ordering::Relaxed);
                DeviceGoneError::error(
                    &self.info.key,
                    format!(
                        "{} is not answering. Is it still connected and unlocked?",
                        self.info.name
                    ),
                )
            }
            _ => e,
        })
    }

    fn call<T: Send + 'static>(
        &self,
        lane: Lane,
        deadline: Duration,
        f: impl FnOnce(&connection::Connection) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        self.checked(self.interactive.call(lane, deadline, f))
    }
}

impl DeviceSession for WpdSession {
    fn storages(&self) -> io::Result<Vec<DeviceObject>> {
        self.call(Lane::Now, CALL_DEADLINE, |c| c.storages())
    }

    fn children(&self, parent_id: &str, _cancel: &CancelToken) -> io::Result<Vec<DeviceObject>> {
        let parent = parent_id.to_string();
        self.call(Lane::Now, LISTING_DEADLINE, move |c| c.children(&parent))
    }

    fn read(
        &self,
        id: &str,
        limit: Option<u64>,
        sink: &mut dyn FnMut(&[u8]) -> io::Result<()>,
        cancel: &CancelToken,
    ) -> io::Result<u64> {
        // A bounded read is a preview, which the user is waiting on; a whole file is a copy.
        let actor = match limit {
            Some(_) => None,
            None => Some(self.checked(self.bulk())?),
        };
        let (tx, rx) = mpsc::sync_channel::<io::Result<Vec<u8>>>(4);
        let id = id.to_string();
        let job = move |connection: &Result<connection::Connection, io::Error>| {
            let outcome = match connection {
                Ok(c) => c
                    .read(&id, limit, |chunk| tx.send(Ok(chunk)).is_ok())
                    .map(|_| ()),
                Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
            };
            if let Err(e) = outcome {
                let _ = tx.send(Err(e));
            }
        };
        match &actor {
            Some(a) => a.spawn(Lane::Now, job),
            None => self.interactive.spawn(Lane::Now, job),
        }
        let mut total = 0u64;
        loop {
            match rx.recv_timeout(STALL_DEADLINE) {
                Ok(Ok(chunk)) => {
                    if cancel.is_cancelled() {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled."));
                    }
                    sink(&chunk)?;
                    total += chunk.len() as u64;
                }
                Ok(Err(e)) => return self.checked(Err(e)),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(total),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return self.checked(Err(io::Error::from(io::ErrorKind::TimedOut)));
                }
            }
        }
    }

    fn thumbnail(&self, id: &str) -> io::Result<Option<Vec<u8>>> {
        let id = id.to_string();
        self.call(Lane::Later, CALL_DEADLINE, move |c| c.thumbnail(&id))
    }

    fn create_folder(&self, parent_id: &str, name: &str) -> io::Result<DeviceObject> {
        let (parent, name) = (parent_id.to_string(), name.to_string());
        self.call(Lane::Now, CALL_DEADLINE, move |c| {
            c.create_folder(&parent, &name)
        })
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
        let actor = self.checked(self.bulk())?;
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(2);
        let (done_tx, done_rx) = mpsc::sync_channel::<io::Result<DeviceObject>>(1);
        let (parent, name) = (parent_id.to_string(), name.to_string());
        actor.spawn(Lane::Now, move |connection| {
            let outcome = match connection {
                Ok(c) => c.upload(&parent, &name, size, modified, || rx.recv().ok()),
                Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
            };
            let _ = done_tx.send(outcome);
        });
        let mut sent = 0u64;
        let mut buffer = vec![0u8; CHUNK];
        let stopped = loop {
            if cancel.is_cancelled() || !progress(sent) {
                break true;
            }
            let n = match source.read(&mut buffer) {
                Ok(0) => break false,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    drop(tx);
                    let _ = done_rx.recv_timeout(STALL_DEADLINE);
                    return Err(e);
                }
            };
            let mut chunk = buffer[..n].to_vec();
            let started = Instant::now();
            let mut delivered = true;
            loop {
                match tx.try_send(chunk) {
                    Ok(()) => break,
                    Err(TrySendError::Full(back)) => {
                        if started.elapsed() > STALL_DEADLINE {
                            return self.checked(Err(io::Error::from(io::ErrorKind::TimedOut)));
                        }
                        chunk = back;
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    // The device side ended early: its answer says why.
                    Err(TrySendError::Disconnected(_)) => {
                        delivered = false;
                        break;
                    }
                }
            }
            if !delivered {
                break false;
            }
            sent += n as u64;
        };
        drop(tx);
        let outcome = match done_rx.recv_timeout(STALL_DEADLINE * 2) {
            Ok(outcome) => outcome,
            Err(_) => Err(io::Error::from(io::ErrorKind::TimedOut)),
        };
        if stopped {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled."));
        }
        if outcome.is_ok() {
            progress(sent);
        }
        self.checked(outcome)
    }

    fn delete(&self, id: &str) -> io::Result<()> {
        let id = id.to_string();
        self.call(Lane::Now, CALL_DEADLINE, move |c| c.delete(&id))
    }

    fn rename(&self, id: &str, new_name: &str) -> io::Result<()> {
        let (id, new_name) = (id.to_string(), new_name.to_string());
        self.call(Lane::Now, CALL_DEADLINE, move |c| c.rename(&id, &new_name))
    }

    fn move_to(&self, id: &str, new_parent_id: &str) -> io::Result<()> {
        let (id, parent) = (id.to_string(), new_parent_id.to_string());
        self.call(Lane::Now, CALL_DEADLINE, move |c| c.move_to(&id, &parent))
    }
}
