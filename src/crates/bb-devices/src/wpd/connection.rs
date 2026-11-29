//! One open `IPortableDevice` and the calls made on it. Everything here runs on the actor thread
//! that opened it (`actor.rs`); nothing here is shared between threads.

use std::io;
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::Duration;

use bb_base::FileTime;
use windows::Win32::Devices::PortableDevices::*;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, IStream, STGC_DEFAULT, STGM_READ,
};
use windows_core::{GUID, HRESULT, HSTRING, Interface, PCWSTR, PWSTR, implement};

use super::props::{self, com};
use crate::model::DeviceObject;

/// What a listing asks of each child, in one bulk read.
const OBJECT_KEYS: [PROPERTYKEY; 8] = [
    WPD_OBJECT_ID,
    WPD_OBJECT_PARENT_ID,
    WPD_OBJECT_NAME,
    WPD_OBJECT_ORIGINAL_FILE_NAME,
    WPD_OBJECT_CONTENT_TYPE,
    WPD_OBJECT_SIZE,
    WPD_OBJECT_DATE_MODIFIED,
    WPD_OBJECT_PERSISTENT_UNIQUE_ID,
];

/// How long a bulk read may go without a word from the device before the listing gives up.
const BULK_SILENCE: Duration = Duration::from_secs(30);

/// The chunk a read hands its sink, unless the device says it prefers bigger.
pub(super) const CHUNK: usize = 1 << 20;

pub(super) struct Connection {
    device: IPortableDevice,
    content: IPortableDeviceContent,
    properties: IPortableDeviceProperties,
    resources: IPortableDeviceResources,
    bulk: Option<IPortableDevicePropertiesBulk>,
    /// The registration for the device's events, when this connection listens.
    cookie: Option<String>,
}

impl Connection {
    pub(super) fn open(pnp_id: &str) -> io::Result<Connection> {
        // SAFETY: in-process classes; every interface is owned by the returned value.
        unsafe {
            let device: IPortableDevice =
                CoCreateInstance(&PortableDeviceFTM, None, CLSCTX_INPROC_SERVER).map_err(com)?;
            let client = props::new_values()?;
            client
                .SetStringValue(&WPD_CLIENT_NAME, &HSTRING::from("BertBrowser"))
                .map_err(com)?;
            client
                .SetUnsignedIntegerValue(&WPD_CLIENT_MAJOR_VERSION, 2)
                .map_err(com)?;
            client
                .SetUnsignedIntegerValue(&WPD_CLIENT_MINOR_VERSION, 0)
                .map_err(com)?;
            client
                .SetUnsignedIntegerValue(&WPD_CLIENT_REVISION, 0)
                .map_err(com)?;
            // SECURITY_IMPERSONATION: the driver acts as this user, as Explorer's connection does.
            client
                .SetUnsignedIntegerValue(&WPD_CLIENT_SECURITY_QUALITY_OF_SERVICE, 0x0002_0000)
                .map_err(com)?;
            device.Open(&HSTRING::from(pnp_id), &client).map_err(com)?;
            let content = device.Content().map_err(com)?;
            let properties = content.Properties().map_err(com)?;
            let resources = content.Transfer().map_err(com)?;
            let bulk = properties.cast::<IPortableDevicePropertiesBulk>().ok();
            Ok(Connection {
                device,
                content,
                properties,
                resources,
                bulk,
                cookie: None,
            })
        }
    }

    /// Listens for the device saying an object was added, removed or changed (a photo just taken),
    /// and tells `changed`. A device that never says so is browsed all the same; F5 reads it again.
    pub(super) fn listen(&mut self, changed: std::sync::Arc<dyn Fn() + Send + Sync>) {
        let callback: IPortableDeviceEventCallback = EventSink { changed }.into();
        // SAFETY: the callback is kept alive by the device until Unadvise, which `close` calls.
        if let Ok(cookie) = unsafe { self.device.Advise(0, &callback, None) } {
            self.cookie = Some(props::take_pwstr(cookie));
        }
    }

    /// The storages: the device object's functional children of the storage category.
    pub(super) fn storages(&self) -> io::Result<Vec<DeviceObject>> {
        let keys = props::keys(&[
            WPD_OBJECT_ID,
            WPD_OBJECT_NAME,
            WPD_OBJECT_CONTENT_TYPE,
            WPD_FUNCTIONAL_OBJECT_CATEGORY,
            WPD_STORAGE_DESCRIPTION,
            WPD_OBJECT_PERSISTENT_UNIQUE_ID,
        ])?;
        let mut out = Vec::new();
        for id in self.child_ids(&WPD_DEVICE_OBJECT_ID.to_string_lossy())? {
            // SAFETY: a property read of an id the device just listed.
            let Ok(values) = (unsafe { self.properties.GetValues(&HSTRING::from(&id), &keys) })
            else {
                continue;
            };
            if props::guid(&values, &WPD_FUNCTIONAL_OBJECT_CATEGORY)
                != Some(WPD_FUNCTIONAL_CATEGORY_STORAGE)
            {
                continue;
            }
            let name = props::string(&values, &WPD_STORAGE_DESCRIPTION)
                .or_else(|| props::string(&values, &WPD_OBJECT_NAME))
                .unwrap_or_else(|| "Storage".to_string());
            let mut storage = DeviceObject::folder(&id, &name);
            storage.persistent_id =
                props::string(&values, &WPD_OBJECT_PERSISTENT_UNIQUE_ID).unwrap_or_default();
            out.push(storage);
        }
        Ok(out)
    }

    /// A folder's children. **One bulk read of the whole folder** where the device supports it, which
    /// is the difference between a second and a minute on a camera roll; then a bulk read of the
    /// listed ids; and only as a last resort a read per object.
    pub(super) fn children(&self, parent_id: &str) -> io::Result<Vec<DeviceObject>> {
        if let Some(bulk) = &self.bulk {
            if let Ok(found) = self.bulk_by_parent(bulk, parent_id) {
                return Ok(found);
            }
            let ids = self.child_ids(parent_id)?;
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            if let Ok(found) = self.bulk_by_ids(bulk, parent_id, &ids) {
                return Ok(found);
            }
            return self.one_by_one(parent_id, &ids);
        }
        let ids = self.child_ids(parent_id)?;
        self.one_by_one(parent_id, &ids)
    }

    fn child_ids(&self, parent_id: &str) -> io::Result<Vec<String>> {
        // SAFETY: the enumerator hands out strings we free with take_pwstr.
        unsafe {
            let ids = self
                .content
                .EnumObjects(0, &HSTRING::from(parent_id), None)
                .map_err(com)?;
            let mut out = Vec::new();
            loop {
                let mut batch = [PWSTR::null(); 256];
                let mut fetched = 0u32;
                let hr = ids.Next(&mut batch, &mut fetched);
                for p in batch.iter().take(fetched as usize) {
                    out.push(props::take_pwstr(*p));
                }
                if hr.is_err() {
                    return Err(com(windows_core::Error::from_hresult(hr)));
                }
                if fetched == 0 || hr == HRESULT(1) {
                    break;
                }
            }
            Ok(out)
        }
    }

    fn bulk_by_parent(
        &self,
        bulk: &IPortableDevicePropertiesBulk,
        parent_id: &str,
    ) -> io::Result<Vec<DeviceObject>> {
        let keys = props::keys(&OBJECT_KEYS)?;
        self.run_bulk(bulk, parent_id, |callback| {
            // SAFETY: the keys and callback outlive the queued operation, which run_bulk waits out.
            unsafe {
                bulk.QueueGetValuesByObjectFormat(
                    &WPD_OBJECT_FORMAT_ALL,
                    &HSTRING::from(parent_id),
                    1,
                    &keys,
                    callback,
                )
            }
        })
    }

    fn bulk_by_ids(
        &self,
        bulk: &IPortableDevicePropertiesBulk,
        parent_id: &str,
        ids: &[String],
    ) -> io::Result<Vec<DeviceObject>> {
        let keys = props::keys(&OBJECT_KEYS)?;
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let collection = props::id_collection(&refs)?;
        self.run_bulk(bulk, parent_id, |callback| {
            // SAFETY: as above.
            unsafe { bulk.QueueGetValuesByObjectList(&collection, &keys, callback) }
        })
    }

    fn run_bulk(
        &self,
        bulk: &IPortableDevicePropertiesBulk,
        parent_id: &str,
        queue: impl FnOnce(&IPortableDevicePropertiesBulkCallback) -> windows_core::Result<GUID>,
    ) -> io::Result<Vec<DeviceObject>> {
        let (tx, rx) = mpsc::channel();
        let callback: IPortableDevicePropertiesBulkCallback = BulkSink {
            parent_id: parent_id.to_string(),
            events: Mutex::new(tx),
        }
        .into();
        let context = queue(&callback).map_err(com)?;
        // SAFETY: a context the queue call just returned.
        unsafe { bulk.Start(&context) }.map_err(com)?;
        let mut out = Vec::new();
        loop {
            match rx.recv_timeout(BULK_SILENCE) {
                Ok(BulkEvent::Rows(rows)) => out.extend(rows),
                Ok(BulkEvent::End(hr)) => {
                    return if hr.is_ok() {
                        Ok(out)
                    } else {
                        Err(com(windows_core::Error::from_hresult(hr)))
                    };
                }
                Err(_) => {
                    // SAFETY: cancelling the context we started.
                    let _ = unsafe { bulk.Cancel(&context) };
                    return Err(io::Error::new(
                        io::ErrorKind::NotConnected,
                        "The device stopped answering.",
                    ));
                }
            }
        }
    }

    fn one_by_one(&self, parent_id: &str, ids: &[String]) -> io::Result<Vec<DeviceObject>> {
        let keys = props::keys(&OBJECT_KEYS)?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            // SAFETY: a property read of an id the device just listed.
            if let Ok(values) = unsafe { self.properties.GetValues(&HSTRING::from(id), &keys) }
                && let Some(object) = object_from(&values, Some(id), parent_id)
            {
                out.push(object);
            }
        }
        Ok(out)
    }

    /// Streams an object's default resource (its bytes) to `chunk`, which returns false to stop.
    pub(super) fn read(
        &self,
        id: &str,
        limit: Option<u64>,
        mut chunk: impl FnMut(Vec<u8>) -> bool,
    ) -> io::Result<u64> {
        let (stream, optimal) = self.open_resource(id, &WPD_RESOURCE_DEFAULT)?;
        let size = optimal.max(CHUNK);
        let mut total = 0u64;
        loop {
            let want = match limit {
                Some(l) if l <= total => break,
                Some(l) => size.min((l - total) as usize),
                None => size,
            };
            let mut buffer = vec![0u8; want];
            let mut read = 0u32;
            // SAFETY: `buffer` is valid for `want` bytes.
            let hr =
                unsafe { stream.Read(buffer.as_mut_ptr().cast(), want as u32, Some(&mut read)) };
            if hr.is_err() {
                return Err(com(windows_core::Error::from_hresult(hr)));
            }
            if read == 0 {
                break;
            }
            buffer.truncate(read as usize);
            total += u64::from(read);
            if !chunk(buffer) {
                break;
            }
        }
        Ok(total)
    }

    /// The device's thumbnail of an object, or None when it keeps none.
    pub(super) fn thumbnail(&self, id: &str) -> io::Result<Option<Vec<u8>>> {
        const CAP: usize = 4 << 20;
        let Ok((stream, _)) = self.open_resource(id, &WPD_RESOURCE_THUMBNAIL) else {
            return Ok(None);
        };
        let mut out = Vec::new();
        let mut buffer = vec![0u8; 64 << 10];
        loop {
            let mut read = 0u32;
            // SAFETY: `buffer` is valid for its length.
            let hr = unsafe {
                stream.Read(
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    Some(&mut read),
                )
            };
            if hr.is_err() {
                return Err(com(windows_core::Error::from_hresult(hr)));
            }
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buffer[..read as usize]);
            if out.len() > CAP {
                return Ok(None);
            }
        }
        Ok((!out.is_empty()).then_some(out))
    }

    fn open_resource(&self, id: &str, key: &PROPERTYKEY) -> io::Result<(IStream, usize)> {
        let mut optimal = 0u32;
        let mut stream: Option<IStream> = None;
        // SAFETY: out-pointers the call fills.
        unsafe {
            self.resources
                .GetStream(
                    &HSTRING::from(id),
                    key,
                    STGM_READ.0,
                    &mut optimal,
                    &mut stream,
                )
                .map_err(com)?;
        }
        let stream = stream.ok_or_else(|| io::Error::other("The device gave no data."))?;
        Ok((stream, optimal as usize))
    }

    pub(super) fn create_folder(&self, parent_id: &str, name: &str) -> io::Result<DeviceObject> {
        let values = props::new_values()?;
        let mut new_id = PWSTR::null();
        // SAFETY: values owned here; the new id is the device's allocation, freed by take_pwstr.
        unsafe {
            values
                .SetStringValue(&WPD_OBJECT_PARENT_ID, &HSTRING::from(parent_id))
                .map_err(com)?;
            values
                .SetStringValue(&WPD_OBJECT_NAME, &HSTRING::from(name))
                .map_err(com)?;
            values
                .SetStringValue(&WPD_OBJECT_ORIGINAL_FILE_NAME, &HSTRING::from(name))
                .map_err(com)?;
            values
                .SetGuidValue(&WPD_OBJECT_CONTENT_TYPE, &WPD_CONTENT_TYPE_FOLDER)
                .map_err(com)?;
            values
                .SetGuidValue(&WPD_OBJECT_FORMAT, &WPD_OBJECT_FORMAT_PROPERTIES_ONLY)
                .map_err(com)?;
            self.content
                .CreateObjectWithPropertiesOnly(&values, &mut new_id)
                .map_err(com)?;
        }
        Ok(DeviceObject::folder(&props::take_pwstr(new_id), name))
    }

    /// Creates a file and fills it from `next`, which hands over chunks until it returns None. The
    /// object only exists once all `size` bytes are in and committed; anything short is reverted.
    pub(super) fn upload(
        &self,
        parent_id: &str,
        name: &str,
        size: u64,
        modified: FileTime,
        mut next: impl FnMut() -> Option<Vec<u8>>,
    ) -> io::Result<DeviceObject> {
        let values = props::new_values()?;
        let mut stream: Option<IStream> = None;
        let mut optimal = 0u32;
        // SAFETY: values owned here; the stream is ours until it is committed or reverted.
        unsafe {
            values
                .SetStringValue(&WPD_OBJECT_PARENT_ID, &HSTRING::from(parent_id))
                .map_err(com)?;
            values
                .SetStringValue(&WPD_OBJECT_NAME, &HSTRING::from(name))
                .map_err(com)?;
            values
                .SetStringValue(&WPD_OBJECT_ORIGINAL_FILE_NAME, &HSTRING::from(name))
                .map_err(com)?;
            values
                .SetUnsignedLargeIntegerValue(&WPD_OBJECT_SIZE, size)
                .map_err(com)?;
            values
                .SetGuidValue(&WPD_OBJECT_CONTENT_TYPE, &WPD_CONTENT_TYPE_GENERIC_FILE)
                .map_err(com)?;
            values
                .SetGuidValue(&WPD_OBJECT_FORMAT, &WPD_OBJECT_FORMAT_UNSPECIFIED)
                .map_err(com)?;
            props::set_date(&values, &WPD_OBJECT_DATE_MODIFIED, modified)?;
            self.content
                .CreateObjectWithPropertiesAndData(
                    &values,
                    &mut stream,
                    &mut optimal,
                    std::ptr::null_mut(),
                )
                .map_err(com)?;
        }
        let stream = stream.ok_or_else(|| io::Error::other("The device took no data."))?;
        let mut written = 0u64;
        let outcome = (|| -> io::Result<()> {
            while let Some(chunk) = next() {
                let mut at = 0usize;
                while at < chunk.len() {
                    let mut wrote = 0u32;
                    // SAFETY: the slice is valid for its length.
                    let hr = unsafe {
                        stream.Write(
                            chunk[at..].as_ptr().cast(),
                            (chunk.len() - at) as u32,
                            Some(&mut wrote),
                        )
                    };
                    if hr.is_err() {
                        return Err(com(windows_core::Error::from_hresult(hr)));
                    }
                    if wrote == 0 {
                        return Err(io::Error::other("The device stopped taking data."));
                    }
                    at += wrote as usize;
                }
                written += chunk.len() as u64;
            }
            if written != size {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "The copy stopped.",
                ));
            }
            // SAFETY: committing the stream we filled.
            unsafe { stream.Commit(STGC_DEFAULT) }.map_err(com)
        })();
        if let Err(e) = outcome {
            // SAFETY: abandons the object the device was creating.
            let _ = unsafe { stream.Revert() };
            return Err(e);
        }
        // SAFETY: the committed stream is the device's data stream, which knows its new object.
        let id = unsafe {
            stream
                .cast::<IPortableDeviceDataStream>()
                .and_then(|s| s.GetObjectID())
                .map(props::take_pwstr)
                .map_err(com)?
        };
        Ok(DeviceObject {
            id,
            persistent_id: String::new(),
            name: name.to_string(),
            is_folder: false,
            size: size as i64,
            modified,
        })
    }

    pub(super) fn delete(&self, id: &str) -> io::Result<()> {
        let ids = props::id_collection(&[id])?;
        // SAFETY: a collection owned here; no results asked for.
        unsafe {
            self.content.Delete(
                PORTABLE_DEVICE_DELETE_WITH_RECURSION.0 as u32,
                &ids,
                std::ptr::null_mut(),
            )
        }
        .map_err(com)
    }

    pub(super) fn rename(&self, id: &str, new_name: &str) -> io::Result<()> {
        let mut last = None;
        for key in [WPD_OBJECT_ORIGINAL_FILE_NAME, WPD_OBJECT_NAME] {
            let values = props::new_values()?;
            // SAFETY: values owned here; the results collection says per key whether it took.
            let outcome = unsafe {
                values
                    .SetStringValue(&key, &HSTRING::from(new_name))
                    .and_then(|_| self.properties.SetValues(&HSTRING::from(id), &values))
                    .and_then(|results| match results.GetErrorValue(&key) {
                        Ok(hr) if hr.is_err() => Err(windows_core::Error::from_hresult(hr)),
                        _ => Ok(()),
                    })
            };
            match outcome {
                Ok(()) => return Ok(()),
                Err(e) => last = Some(com(e)),
            }
        }
        Err(last.unwrap_or_else(|| io::Error::other("The device refused the new name.")))
    }

    pub(super) fn move_to(&self, id: &str, new_parent_id: &str) -> io::Result<()> {
        let ids = props::id_collection(&[id])?;
        // SAFETY: a collection owned here; no results asked for.
        unsafe {
            self.content
                .Move(&ids, &HSTRING::from(new_parent_id), std::ptr::null_mut())
        }
        .map_err(com)
    }

    pub(super) fn close(&self) {
        // SAFETY: undoing this connection's own registration, then closing the connection it opened.
        unsafe {
            if let Some(cookie) = &self.cookie {
                let _ = self.device.Unadvise(&HSTRING::from(cookie));
            }
            let _ = self.device.Close();
        }
    }
}

/// One child read from a values bag, or None when it is not a child of `parent_id` (a bulk read by
/// format can include the parent itself).
fn object_from(
    values: &IPortableDeviceValues,
    id: Option<&str>,
    parent_id: &str,
) -> Option<DeviceObject> {
    let id = match id {
        Some(id) => id.to_string(),
        None => props::string(values, &WPD_OBJECT_ID)?,
    };
    if let Some(parent) = props::string(values, &WPD_OBJECT_PARENT_ID)
        && parent != parent_id
    {
        return None;
    }
    let content_type = props::guid(values, &WPD_OBJECT_CONTENT_TYPE);
    let is_folder = content_type == Some(WPD_CONTENT_TYPE_FOLDER)
        || content_type == Some(WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT);
    let name = props::string(values, &WPD_OBJECT_ORIGINAL_FILE_NAME)
        .or_else(|| props::string(values, &WPD_OBJECT_NAME))?;
    Some(DeviceObject {
        id,
        persistent_id: props::string(values, &WPD_OBJECT_PERSISTENT_UNIQUE_ID).unwrap_or_default(),
        name,
        is_folder,
        size: if is_folder {
            -1
        } else {
            props::unsigned(values, &WPD_OBJECT_SIZE)
                .and_then(|s| i64::try_from(s).ok())
                .unwrap_or(-1)
        },
        modified: props::date(values, &WPD_OBJECT_DATE_MODIFIED),
    })
}

enum BulkEvent {
    Rows(Vec<DeviceObject>),
    End(HRESULT),
}

/// Hears a bulk read on WPD's own thread and passes plain rows back to the actor.
#[implement(IPortableDevicePropertiesBulkCallback)]
struct BulkSink {
    parent_id: String,
    events: Mutex<mpsc::Sender<BulkEvent>>,
}

impl IPortableDevicePropertiesBulkCallback_Impl for BulkSink_Impl {
    fn OnStart(&self, _context: *const GUID) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnProgress(
        &self,
        _context: *const GUID,
        results: windows_core::Ref<IPortableDeviceValuesCollection>,
    ) -> windows_core::Result<()> {
        let Some(results) = results.as_ref() else {
            return Ok(());
        };
        let mut rows = Vec::new();
        // SAFETY: reads of the collection WPD handed this call.
        unsafe {
            let mut count = 0u32;
            // The binding says `*const`, but the count is written: a pointer from `&mut`, never `&`.
            results.GetCount(std::ptr::addr_of_mut!(count).cast_const())?;
            for i in 0..count {
                if let Ok(values) = results.GetAt(i)
                    && let Some(row) = object_from(&values, None, &self.parent_id)
                {
                    rows.push(row);
                }
            }
        }
        let _ = self
            .events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(BulkEvent::Rows(rows));
        Ok(())
    }

    fn OnEnd(&self, _context: *const GUID, status: HRESULT) -> windows_core::Result<()> {
        let _ = self
            .events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send(BulkEvent::End(status));
        Ok(())
    }
}

/// Hears the device's events on WPD's own thread and passes on only that something changed.
#[implement(IPortableDeviceEventCallback)]
struct EventSink {
    changed: std::sync::Arc<dyn Fn() + Send + Sync>,
}

impl IPortableDeviceEventCallback_Impl for EventSink_Impl {
    fn OnEvent(
        &self,
        parameters: windows_core::Ref<IPortableDeviceValues>,
    ) -> windows_core::Result<()> {
        if let Some(values) = parameters.as_ref()
            && let Some(event) = props::guid(values, &WPD_EVENT_PARAMETER_EVENT_ID)
            && (event == WPD_EVENT_OBJECT_ADDED
                || event == WPD_EVENT_OBJECT_REMOVED
                || event == WPD_EVENT_OBJECT_UPDATED)
        {
            (self.changed)();
        }
        Ok(())
    }
}

// PCWSTR -> String for the WPD constant ids.
trait LossyWide {
    fn to_string_lossy(&self) -> String;
}

impl LossyWide for PCWSTR {
    fn to_string_lossy(&self) -> String {
        // SAFETY: the WPD constants are static NUL-terminated strings.
        unsafe { self.to_string() }.unwrap_or_default()
    }
}
