//! Enough about an entry on disk to tell whether it is still the one something wrote.
//! Spec: Core/Services/EntryStamp.cs.
//!
//! The undo history needs it where an undo would otherwise act on whatever happens to be at a path
//! now rather than on what it put there: removing a pasted file, and swapping an edited archive for
//! its original. **Creation time is part of it.** A copy keeps its source's last-write time, so an
//! original restored under a copy's name can match on length and last write; a creation time is set
//! when the entry is made. Not infallibly (NTFS tunnels a creation time onto a name reused within
//! seconds, which is exactly what an Overwrite does), so the stamp is a second guard, not the only
//! one.

use windows_sys::Win32::Storage::FileSystem::{
    GetFileAttributesExW, GetFileExInfoStandard, WIN32_FILE_ATTRIBUTE_DATA,
};

use crate::FileTime;
use crate::attributes::DIRECTORY;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryStamp {
    /// -1 for a folder: its contents are not measured, only its identity.
    pub length: i64,
    pub write_utc: FileTime,
    pub created_utc: FileTime,
}

impl EntryStamp {
    /// The stamp of whatever is at `path`, or None when nothing is.
    ///
    /// Read from the entry's directory record (`GetFileAttributesExW`), which opens nothing: a stamp is taken
    /// of every file a paste writes, and opening each one was a handle, and a scan by any filter driver, per
    /// file. Like `symlink_metadata`, a link is stamped as itself, never its target.
    pub fn of(path: &str) -> Option<EntryStamp> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: a zeroed out-struct of the type the info level names, and a NUL-terminated path.
        let data = unsafe {
            let mut data: WIN32_FILE_ATTRIBUTE_DATA = std::mem::zeroed();
            if GetFileAttributesExW(
                wide.as_ptr(),
                GetFileExInfoStandard,
                (&mut data as *mut WIN32_FILE_ATTRIBUTE_DATA).cast(),
            ) == 0
            {
                return None;
            }
            data
        };
        let time = |t: windows_sys::Win32::Foundation::FILETIME| {
            FileTime((u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) as i64)
        };
        Some(EntryStamp {
            length: if data.dwFileAttributes & DIRECTORY != 0 {
                -1
            } else {
                (u64::from(data.nFileSizeHigh) << 32 | u64::from(data.nFileSizeLow)) as i64
            },
            write_utc: time(data.ftLastWriteTime),
            created_utc: time(data.ftCreationTime),
        })
    }

    /// Whether what is at `path` is still the entry this stamp was taken of. A folder is compared by
    /// creation time alone, since writing inside it moves its last-write time without making it a
    /// different folder.
    pub fn matches(&self, path: &str) -> bool {
        match Self::of(path) {
            Some(now) => {
                now.length == self.length
                    && now.created_utc == self.created_utc
                    && (self.length < 0 || now.write_utc == self.write_utc)
            }
            None => false,
        }
    }
}
