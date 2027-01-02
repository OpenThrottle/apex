//! How many names a file has, which std does not say on Windows.

#![allow(unsafe_code)]

use std::os::windows::io::AsRawHandle as _;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
};

/// What tells the file `path` from any other, and how many names (hard links) it has. `None` when it
/// cannot be read.
#[must_use]
pub fn of(path: &Path) -> Option<((u64, u64), u64)> {
    let file = std::fs::File::open(path).ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open until the end of this function, and `info` is ours to write.
    let done = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) };
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    (done != 0).then(|| {
        (
            (u64::from(info.dwVolumeSerialNumber), index),
            u64::from(info.nNumberOfLinks),
        )
    })
}
