//! What the system keeps about the user's environment, which a program started before the last
//! change to it does not have: an installer adds to the PATH in the registry, and only programs
//! started after that by the desktop see it.

#![allow(unsafe_code)]

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::OsStringExt as _;

use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};

use super::wide;

/// Whose part of the registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hive {
    User,
    Machine,
}

/// The text of the registry value `name` in `key`, with the variables in it filled in. `None` when
/// there is none.
#[must_use]
pub fn registry_text(hive: Hive, key: &str, name: &str) -> Option<OsString> {
    let hive = match hive {
        Hive::User => HKEY_CURRENT_USER,
        Hive::Machine => HKEY_LOCAL_MACHINE,
    };
    let (key, name) = (wide(key), wide(name));
    // In bytes. It is asked for first; one that grew meanwhile is asked for again.
    let mut size = 0_u32;
    let mut text: Vec<u16> = Vec::new();
    for _ in 0..4 {
        let room = if text.is_empty() {
            std::ptr::null_mut()
        } else {
            text.as_mut_ptr().cast()
        };
        // `RRF_RT_REG_SZ` alone also takes a value with variables and fills them in. Naming
        // `RRF_RT_REG_EXPAND_SZ` beside it is refused.
        // SAFETY: the names end in a zero, and `text` has room for `size` bytes.
        let result = unsafe {
            RegGetValueW(
                hive,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                room,
                &raw mut size,
            )
        };
        let units = usize::try_from(size).ok()? / 2;
        if result == 0 && !text.is_empty() {
            let end = text.iter().take(units).position(|unit| *unit == 0);
            text.truncate(end.unwrap_or(units));
            return Some(OsString::from_wide(&text)).filter(|text| !text.is_empty());
        }
        /// `ERROR_MORE_DATA`.
        const MORE: u32 = 234;
        if (result != 0 && result != MORE) || units == 0 {
            return None;
        }
        // Filling a variable in can take more than was said.
        text = vec![0; units + 512];
        size = u32::try_from(text.len() * 2).ok()?;
    }
    None
}

/// The PATH a program started now by the user would get: the machine's, then their own.
#[must_use]
pub fn user_path() -> Option<OsString> {
    let machine = registry_text(
        Hive::Machine,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        "Path",
    );
    let user = registry_text(Hive::User, "Environment", "Path");
    let parts: Vec<OsString> = [machine, user].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(OsStr::new(";")))
}
