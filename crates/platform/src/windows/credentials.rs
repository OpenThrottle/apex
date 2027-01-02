//! Windows Credential Manager: generic credentials of the signed-in user, which Windows keeps
//! encrypted with a key of that user's sign-in. Names are compared without regard to case.

#![allow(unsafe_code)]

use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_NO_SUCH_LOGON_SESSION, ERROR_NOT_FOUND};
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
    CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW,
};

use super::wide;

/// The most bytes one credential holds.
pub const MAX_BYTES: usize = CRED_MAX_CREDENTIAL_BLOB_SIZE as usize;

/// The last failure; `None` when it is that there is no such credential.
fn last_error() -> Option<io::Error> {
    let err = io::Error::last_os_error();
    let code = err.raw_os_error().and_then(|code| u32::try_from(code).ok());
    match code {
        Some(ERROR_NOT_FOUND) => None,
        Some(ERROR_NO_SUCH_LOGON_SESSION) => Some(io::Error::other(format!(
            "it is closed to a program outside the user's own Windows sign-in, such as one started \
             over SSH or by a task that runs while signed out ({err})"
        ))),
        _ => Some(err),
    }
}

/// Save `bytes` under `name`, replacing what is there. It stays on this computer until deleted.
///
/// # Errors
/// More than [`MAX_BYTES`], or Windows' own failure.
pub fn write(name: &str, user: &str, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("a credential holds {MAX_BYTES} bytes at most"),
        ));
    }
    let (mut target, mut user) = (wide(name), wide(user));
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        CredentialBlobSize: u32::try_from(bytes.len()).map_err(io::Error::other)?,
        CredentialBlob: bytes.as_ptr().cast_mut(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: user.as_mut_ptr(),
        ..CREDENTIALW::default()
    };
    // SAFETY: the names end in a zero, the size is that of `bytes`, and all of it outlives the
    // call, which only reads.
    if unsafe { CredWriteW(&raw const credential, 0) } == 0 {
        return Err(last_error().unwrap_or_else(io::Error::last_os_error));
    }
    Ok(())
}

/// The bytes under `name`; `None` when there are none.
///
/// # Errors
/// Windows' own failure.
pub fn read(name: &str) -> io::Result<Option<Vec<u8>>> {
    let target = wide(name);
    let mut found: *mut CREDENTIALW = null_mut();
    // SAFETY: the name ends in a zero, and `found` is ours to write.
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &raw mut found) } == 0 {
        return last_error().map_or(Ok(None), Err);
    }
    // SAFETY: Windows returned one credential, whose bytes are copied before it is freed, once.
    unsafe {
        let credential = found.read_unaligned();
        let (start, size) = (credential.CredentialBlob, credential.CredentialBlobSize);
        let bytes = if start.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(start, size as usize).to_vec()
        };
        CredFree(found.cast_const().cast());
        Ok(Some(bytes))
    }
}

/// Delete what is under `name`. Nothing there is not an error.
///
/// # Errors
/// Windows' own failure.
pub fn delete(name: &str) -> io::Result<()> {
    let target = wide(name);
    // SAFETY: the name ends in a zero.
    if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
        return last_error().map_or(Ok(()), Err);
    }
    Ok(())
}

/// The names that start with `prefix`.
///
/// # Errors
/// Windows' own failure.
pub fn names(prefix: &str) -> io::Result<Vec<String>> {
    let filter = wide(format!("{prefix}*"));
    let mut count = 0_u32;
    let mut found: *mut *mut CREDENTIALW = null_mut();
    // SAFETY: the filter ends in a zero, and `count` and `found` are ours to write.
    if unsafe { CredEnumerateW(filter.as_ptr(), 0, &raw mut count, &raw mut found) } == 0 {
        return last_error().map_or(Ok(Vec::new()), Err);
    }
    // SAFETY: Windows returned `count` credentials, whose zero-terminated names are copied before
    // the whole is freed, once. Nothing promises that they are aligned, and Wine's are not.
    unsafe {
        let names = std::slice::from_raw_parts(found, count as usize)
            .iter()
            .map(|credential| credential.read_unaligned())
            .filter(|credential| credential.Type == CRED_TYPE_GENERIC)
            .map(|credential| {
                let units: Vec<u16> = (0..)
                    .map(|at| credential.TargetName.add(at).read_unaligned())
                    .take_while(|unit| *unit != 0)
                    .collect();
                String::from_utf16_lossy(&units)
            })
            .collect();
        CredFree(found.cast_const().cast());
        Ok(names)
    }
}
