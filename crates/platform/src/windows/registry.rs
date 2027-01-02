//! Writing the user's own part of the registry, `HKEY_CURRENT_USER`, which needs no administrator.
//! Reading text is [`super::environment::registry_text`].

#![allow(unsafe_code)]

use std::io;
use std::ptr::null;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW,
    RegSetKeyValueW,
};

use super::wide;

fn done(result: u32) -> io::Result<()> {
    match result {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(
            i32::try_from(code).unwrap_or(i32::MAX),
        )),
    }
}

/// What is not there needs no deleting.
fn deleted(result: u32) -> io::Result<()> {
    match result {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
        other => done(other),
    }
}

/// Save `text` as the value `name` of `key`, made when it is not there. An empty name is the key's
/// own value.
///
/// # Errors
///
/// Returns the system's error.
pub fn set_text(key: &str, name: &str, text: &str) -> io::Result<()> {
    let (key, name, text) = (wide(key), wide(name), wide(text));
    let bytes = u32::try_from(text.len() * 2).map_err(io::Error::other)?;
    // SAFETY: the names end in a zero, and `text` holds `bytes` bytes.
    done(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            text.as_ptr().cast(),
            bytes,
        )
    })
}

/// Delete the value `name` of `key`.
///
/// # Errors
///
/// Returns the system's error; a value that is not there is none.
pub fn delete_value(key: &str, name: &str) -> io::Result<()> {
    let (key, name) = (wide(key), wide(name));
    // SAFETY: both names end in a zero.
    deleted(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) })
}

/// Delete `key` and everything under it.
///
/// # Errors
///
/// Returns the system's error; a key that is not there is none. An empty `key` is refused: it would
/// be the user's whole registry.
pub fn delete_key(key: &str) -> io::Result<()> {
    if key.trim_matches('\\').is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "no key named"));
    }
    let key = wide(key);
    // SAFETY: the name ends in a zero.
    deleted(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) })
}

/// The first byte of the binary value `name` of `key`; `None` when there is none.
#[must_use]
pub fn first_byte(key: &str, name: &str) -> Option<u8> {
    let (key, name) = (wide(key), wide(name));
    let mut bytes = [0_u8; 64];
    let mut size = 64_u32;
    // SAFETY: the names end in a zero, and `bytes` has room for `size` bytes.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_BINARY,
            null::<u32>().cast_mut(),
            bytes.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    (result == 0 && size > 0).then_some(bytes[0])
}
