//! Reading and writing WPD property values: strings the device allocated, MTP's dates, id lists.

use std::io;

use bb_base::FileTime;
use windows::Win32::Devices::PortableDevices::{
    IPortableDeviceKeyCollection, IPortableDevicePropVariantCollection, IPortableDeviceValues,
    PortableDeviceKeyCollection, PortableDevicePropVariantCollection, PortableDeviceValues,
};
use windows::Win32::Foundation::{FILETIME, PROPERTYKEY, SYSTEMTIME};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Time::{
    FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
    TzSpecificLocalTimeToSystemTime,
};
use windows::Win32::System::Variant::{
    SystemTimeToVariantTime, VT_DATE, VT_LPWSTR, VariantTimeToSystemTime,
};
use windows_core::{GUID, PWSTR};

/// Reads and frees a string WPD allocated.
pub(super) fn take_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated string from CoTaskMemAlloc, read once and freed once.
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

pub(super) fn new_values() -> io::Result<IPortableDeviceValues> {
    // SAFETY: an in-process class with no arguments.
    unsafe { CoCreateInstance(&PortableDeviceValues, None, CLSCTX_INPROC_SERVER) }.map_err(com)
}

pub(super) fn keys(list: &[PROPERTYKEY]) -> io::Result<IPortableDeviceKeyCollection> {
    // SAFETY: an in-process class; each key is copied in by Add.
    unsafe {
        let keys: IPortableDeviceKeyCollection =
            CoCreateInstance(&PortableDeviceKeyCollection, None, CLSCTX_INPROC_SERVER)
                .map_err(com)?;
        for key in list {
            keys.Add(key).map_err(com)?;
        }
        Ok(keys)
    }
}

/// A collection of object ids, as Delete and Move take them.
pub(super) fn id_collection(ids: &[&str]) -> io::Result<IPortableDevicePropVariantCollection> {
    // SAFETY: each PROPVARIANT borrows `wide` for the duration of Add, which copies it.
    unsafe {
        let collection: IPortableDevicePropVariantCollection = CoCreateInstance(
            &PortableDevicePropVariantCollection,
            None,
            CLSCTX_INPROC_SERVER,
        )
        .map_err(com)?;
        for id in ids {
            let mut wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
            let mut pv = PROPVARIANT::default();
            (*pv.Anonymous.Anonymous).vt = VT_LPWSTR;
            (*pv.Anonymous.Anonymous).Anonymous.pwszVal = PWSTR(wide.as_mut_ptr());
            collection.Add(&pv).map_err(com)?;
        }
        Ok(collection)
    }
}

pub(super) fn string(values: &IPortableDeviceValues, key: &PROPERTYKEY) -> Option<String> {
    // SAFETY: the string is the collection's copy for us, freed by take_pwstr.
    unsafe { values.GetStringValue(key).ok().map(take_pwstr) }.filter(|s| !s.is_empty())
}

pub(super) fn unsigned(values: &IPortableDeviceValues, key: &PROPERTYKEY) -> Option<u64> {
    // SAFETY: a plain value read.
    unsafe { values.GetUnsignedLargeIntegerValue(key).ok() }
}

pub(super) fn guid(values: &IPortableDeviceValues, key: &PROPERTYKEY) -> Option<GUID> {
    // SAFETY: a plain value read.
    unsafe { values.GetGuidValue(key).ok() }
}

/// An MTP date, which is a `VT_DATE` in the device's local time with no zone, as UTC.
pub(super) fn date(values: &IPortableDeviceValues, key: &PROPERTYKEY) -> FileTime {
    // SAFETY: the PROPVARIANT is ours to clear; only its date member is read, after checking vt.
    unsafe {
        let Ok(mut pv) = values.GetValue(key) else {
            return FileTime::UNKNOWN;
        };
        let variant = &pv.Anonymous.Anonymous;
        let out = if variant.vt == VT_DATE {
            ole_local_to_utc(variant.Anonymous.date)
        } else {
            FileTime::UNKNOWN
        };
        let _ = PropVariantClear(&mut pv);
        out
    }
}

/// Sets an MTP date from a UTC time.
pub(super) fn set_date(
    values: &IPortableDeviceValues,
    key: &PROPERTYKEY,
    utc: FileTime,
) -> io::Result<()> {
    let Some(date) = utc_to_ole_local(utc) else {
        return Ok(());
    };
    // SAFETY: a VT_DATE owns nothing, so it needs no clearing.
    unsafe {
        let mut pv = PROPVARIANT::default();
        (*pv.Anonymous.Anonymous).vt = VT_DATE;
        (*pv.Anonymous.Anonymous).Anonymous.date = date;
        values.SetValue(key, &pv).map_err(com)
    }
}

fn ole_local_to_utc(date: f64) -> FileTime {
    // SAFETY: out-structs the calls fill.
    unsafe {
        let mut local = SYSTEMTIME::default();
        if VariantTimeToSystemTime(date, &mut local) == 0 {
            return FileTime::UNKNOWN;
        }
        let mut utc = SYSTEMTIME::default();
        if TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).is_err() {
            return FileTime::UNKNOWN;
        }
        let mut ft = FILETIME::default();
        if SystemTimeToFileTime(&utc, &mut ft).is_err() {
            return FileTime::UNKNOWN;
        }
        FileTime(((u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)) as i64)
    }
}

fn utc_to_ole_local(utc: FileTime) -> Option<f64> {
    if utc == FileTime::UNKNOWN || utc.0 <= 0 {
        return None;
    }
    let ft = FILETIME {
        dwLowDateTime: utc.0 as u32,
        dwHighDateTime: (utc.0 >> 32) as u32,
    };
    // SAFETY: out-structs the calls fill.
    unsafe {
        let mut st = SYSTEMTIME::default();
        FileTimeToSystemTime(&ft, &mut st).ok()?;
        let mut local = SYSTEMTIME::default();
        SystemTimeToTzSpecificLocalTime(None, &st, &mut local).ok()?;
        let mut date = 0f64;
        (SystemTimeToVariantTime(&local, &mut date) != 0).then_some(date)
    }
}

/// A COM failure as an `io::Error`, with the kinds callers act on mapped: a device that went away is
/// `NotConnected` (the caller wraps it in `DeviceGoneError`), a refusal is `PermissionDenied`.
pub(super) fn com(e: windows_core::Error) -> io::Error {
    use windows::Win32::Foundation::{
        E_ACCESSDENIED, E_NOTIMPL, ERROR_DEVICE_NOT_CONNECTED, ERROR_FILE_NOT_FOUND,
        ERROR_GEN_FAILURE, ERROR_NOT_READY, ERROR_NOT_SUPPORTED, ERROR_SEM_TIMEOUT,
    };
    let code = e.code();
    let win32 = |w: windows::Win32::Foundation::WIN32_ERROR| code == w.to_hresult();
    let kind = if code == E_ACCESSDENIED {
        io::ErrorKind::PermissionDenied
    } else if code == E_NOTIMPL || win32(ERROR_NOT_SUPPORTED) {
        io::ErrorKind::Unsupported
    } else if win32(ERROR_FILE_NOT_FOUND) {
        io::ErrorKind::NotFound
    } else if win32(ERROR_DEVICE_NOT_CONNECTED)
        || win32(ERROR_GEN_FAILURE)
        || win32(ERROR_NOT_READY)
        || win32(ERROR_SEM_TIMEOUT)
        // E_WPD_DEVICE_NOT_OPEN, E_WPD_DEVICE_IS_HUNG
        || code.0 as u32 == 0x8004_2002
        || code.0 as u32 == 0x8004_2006
    {
        io::ErrorKind::NotConnected
    } else {
        io::ErrorKind::Other
    };
    io::Error::new(kind, e.message().trim().to_string())
}
