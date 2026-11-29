//! Thumbnails of a phone's pictures for the tile view: asked for by path, answered with a file.
//!
//! The host's thumbnail workers may not call the core (the FFI is the UI thread's), so no picture
//! crosses it: the UI thread asks `devices.thumb` and hears `ready` with a file to decode, `pending`,
//! or `none`; a worker of ours fetches the device's own thumbnail into the cache meanwhile and says
//! `Model::DeviceThumbs` when one lands, and the host asks again for what it is still waiting on.
//! **The newest request goes first**: scrolling a camera roll asks for the rows now on screen, and the
//! ones that scrolled past wait (or are cancelled). One worker for every device, since MTP does one
//! thing at a time anyway and a listing must not queue behind a hundred thumbnails.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bb_core::cancel::CancelToken;
use bb_devices::{DeviceGoneError, DevicePath, DeviceThumbCache};
use serde_json::{Value, json};

use crate::app::{Inner, lock};

#[derive(Default)]
struct Queue {
    /// Paths as asked, newest last (one per object, compared without regard to case).
    waiting: Vec<String>,
    running: bool,
    /// Objects the device keeps no thumbnail for: asked once a session.
    none: HashSet<String>,
}

pub(crate) struct DeviceThumbs {
    /// Under the data directory, when the user keeps them (`keepDeviceThumbnails`).
    kept: DeviceThumbCache,
    /// For this session only, when they do not; emptied at start and at close.
    session: DeviceThumbCache,
    queue: Mutex<Queue>,
}

impl DeviceThumbs {
    pub(crate) fn new(data_dir: &std::path::Path) -> DeviceThumbs {
        let session = DeviceThumbCache::new(
            data_dir.join("device-thumbs-session"),
            DeviceThumbCache::DEFAULT_CAP_BYTES,
        );
        session.clear();
        DeviceThumbs {
            kept: DeviceThumbCache::new(
                data_dir.join("device-thumbs"),
                DeviceThumbCache::DEFAULT_CAP_BYTES,
            ),
            session,
            queue: Mutex::default(),
        }
    }

    pub(crate) fn clear_kept(&self) {
        self.kept.clear();
    }

    pub(crate) fn clear_session(&self) {
        self.session.clear();
    }
}

fn key_of(path: &str) -> String {
    bb_paths::fold_upper(path)
}

impl Inner {
    fn thumb_cache(&self) -> &DeviceThumbCache {
        if lock(&self.settings).keep_device_thumbnails {
            &self.extra.device_thumbs.kept
        } else {
            &self.extra.device_thumbs.session
        }
    }

    /// `{state: "ready", file}` | `{state: "pending"}` | `{state: "none"}` for a device file's
    /// thumbnail. Never touches the device: called on the UI thread.
    pub(crate) fn device_thumb(self: &Arc<Self>, path: &str) -> Value {
        let Some(parsed) = DevicePath::parse(path) else {
            return json!({ "state": "none" });
        };
        if let Some(object) = self.devices.cached(&parsed) {
            if object.is_folder {
                return json!({ "state": "none" });
            }
            if let Some(file) = self.thumb_cache().get(&parsed.key, &object) {
                return json!({ "state": "ready", "file": file.to_string_lossy() });
            }
        }
        let key = key_of(path);
        let start = {
            let mut q = lock(&self.extra.device_thumbs.queue);
            if q.none.contains(&key) {
                return json!({ "state": "none" });
            }
            q.waiting.retain(|w| key_of(w) != key);
            q.waiting.push(path.to_string());
            !std::mem::replace(&mut q.running, true)
        };
        if start {
            let inner = Arc::downgrade(self);
            let spawned = std::thread::Builder::new()
                .name("device thumbnails".into())
                .spawn(move || {
                    while let Some(inner) = inner.upgrade() {
                        let next = {
                            let mut q = lock(&inner.extra.device_thumbs.queue);
                            let next = q.waiting.pop();
                            q.running = next.is_some();
                            next
                        };
                        let Some(path) = next else { break };
                        inner.fetch_device_thumb(&path);
                        inner.hub.model(crate::events::Model::DeviceThumbs);
                    }
                });
            if spawned.is_err() {
                lock(&self.extra.device_thumbs.queue).running = false;
            }
        }
        json!({ "state": "pending" })
    }

    /// The row scrolled away before its thumbnail was fetched: it is not.
    pub(crate) fn device_thumb_cancel(&self, path: &str) {
        let key = key_of(path);
        lock(&self.extra.device_thumbs.queue)
            .waiting
            .retain(|w| key_of(w) != key);
    }

    /// Reads one thumbnail from its device into the cache. On the worker.
    fn fetch_device_thumb(&self, path: &str) {
        let Some(parsed) = DevicePath::parse(path) else {
            return;
        };
        let fetched = (|| -> std::io::Result<Option<PathBuf>> {
            let (session, object) = self.devices.resolve(&parsed, &CancelToken::none())?;
            if object.is_folder {
                return Ok(None);
            }
            let cache = self.thumb_cache();
            if let Some(file) = cache.get(&parsed.key, &object) {
                return Ok(Some(file));
            }
            match session.thumbnail(&object.id)? {
                Some(bytes) => cache.put(&parsed.key, &object, &bytes).map(Some),
                None => Ok(None),
            }
        })();
        match fetched {
            Ok(Some(_)) => {}
            // A device that went away may come back: only "it has none" is remembered.
            Err(e) if DeviceGoneError::in_error(&e).is_some() => {}
            _ => {
                lock(&self.extra.device_thumbs.queue)
                    .none
                    .insert(key_of(path));
            }
        }
    }

    /// How much the kept phone thumbnails take: `{bytes, text}`.
    pub(crate) fn device_thumbs_size(&self) -> Value {
        let bytes = self.extra.device_thumbs.kept.size();
        json!({ "bytes": bytes, "text": bb_core::format::byte_size(bytes as i64) })
    }

    /// Removes every kept phone thumbnail. Those of this session stay until it ends.
    pub(crate) fn device_thumbs_clear(&self) {
        self.extra.device_thumbs.clear_kept();
    }
}
