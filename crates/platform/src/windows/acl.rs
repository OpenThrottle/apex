//! Access lists: the current user, and folders only they may open.
//!
//! An access list names who may open a thing by SID, the system's own id of an account. The lists
//! made here are *protected*: what the folder above grants is not inherited.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle as _, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetNamedSecurityInfoW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT,
    SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION, GetAce, GetSecurityDescriptorControl,
    GetSecurityDescriptorDacl, GetTokenInformation, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::wide;

/// The system itself.
const SYSTEM: &str = "S-1-5-18";
/// The administrators of this computer, who can get past any list.
const ADMINISTRATORS: &str = "S-1-5-32-544";
/// Everyone: what a thing with no list at all lets in.
const EVERYONE: &str = "S-1-1-0";
/// Stands for whoever makes a thing in the folder. It grants nothing on the folder itself.
const CREATOR_OWNER: &str = "S-1-3-0";

/// `ACCESS_ALLOWED_ACE_TYPE`.
const ALLOWS: u8 = 0;
/// The entries that take access away or only audit: `ACCESS_DENIED_ACE_TYPE`,
/// `SYSTEM_AUDIT_ACE_TYPE`, and the object and callback forms of a denial.
const ALLOWS_NOTHING: [u8; 5] = [1, 2, 6, 10, 12];

/// Turn the `BOOL` of a Windows call into a result.
fn check(answer: i32) -> io::Result<()> {
    if answer == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Turn the error code some Windows calls return into a result.
fn check_code(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        return Ok(());
    }
    Err(io::Error::from_raw_os_error(code.cast_signed()))
}

/// Memory Windows allocated and the caller must give back.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: made only from pointers whose documentation says to free them with `LocalFree`,
        // and freed once, here. A null pointer is allowed.
        unsafe { LocalFree(self.0) };
    }
}

/// `sid` in its text form, `S-1-…`.
///
/// # Safety
///
/// `sid` must point to a valid SID.
unsafe fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = null_mut();
    // SAFETY: the caller vouches for `sid`; `text` receives a buffer that `Local` frees.
    check(unsafe { ConvertSidToStringSidW(sid, &raw mut text) })?;
    let _free = Local(text.cast());
    let mut len = 0;
    // SAFETY: the call succeeded, so `text` is zero-terminated.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: the `len` units before the terminator were just read.
    Ok(String::from_utf16_lossy(unsafe {
        std::slice::from_raw_parts(text, len)
    }))
}

/// The SID of the user this process runs as.
///
/// # Errors
///
/// Returns the system's error when the process's own token cannot be read.
pub fn current_user() -> io::Result<String> {
    let mut token: HANDLE = null_mut();
    // SAFETY: the pseudo handle of this process is always valid; `token` receives the handle.
    check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) })?;
    // SAFETY: the call succeeded, so the handle is open and this process's to close.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    // A `TOKEN_USER` and the longest SID (68 bytes) after it, aligned for the pointer it holds.
    let mut buffer = [0_u64; 32];
    let mut used = 0;
    // SAFETY: the buffer is writable and its length is given in bytes.
    check(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            u32::try_from(size_of_val(&buffer)).unwrap_or(0),
            &raw mut used,
        )
    })?;
    // SAFETY: the call wrote a `TOKEN_USER`, whose SID points into the buffer still alive here.
    unsafe { sid_text((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid) }
}

/// Who may do what with a thing, and who owns it.
pub(super) struct Descriptor(Local);

// SAFETY: the memory is never written after it was made, and `LocalFree` may run on any thread.
unsafe impl Send for Descriptor {}
// SAFETY: as above, it is only read.
unsafe impl Sync for Descriptor {}

impl std::fmt::Debug for Descriptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Descriptor")
    }
}

impl Descriptor {
    /// Full access for `user` alone, who owns it.
    pub(super) fn only(user: &str) -> io::Result<Self> {
        Self::from_text(&format!("O:{user}D:P(A;;FA;;;{user})"))
    }

    /// Full access for `user`, the system and administrators, handed down to all that is made in
    /// the folder.
    fn folder(user: &str) -> io::Result<Self> {
        Self::from_text(&format!(
            "O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;{SYSTEM})(A;OICI;FA;;;{ADMINISTRATORS})"
        ))
    }

    /// Read a descriptor in the security descriptor definition language.
    pub(super) fn from_text(text: &str) -> io::Result<Self> {
        let mut raw: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: the text is zero-terminated; `raw` receives a buffer that `Local` frees.
        check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(text).as_ptr(),
                SDDL_REVISION_1,
                &raw mut raw,
                null_mut(),
            )
        })?;
        Ok(Self(Local(raw)))
    }

    /// What a call that makes something takes. Valid while `self` is.
    pub(super) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
            lpSecurityDescriptor: self.0.0,
            bInheritHandle: 0,
        }
    }
}

/// Make `dir`, and the folders above it that are missing, for the current user alone (with the
/// system and administrators) from the start. A folder that exists is left as it is.
///
/// # Errors
///
/// Returns the I/O error.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    let dir = std::path::absolute(dir)?;
    let missing: Vec<&Path> = dir.ancestors().take_while(|at| !at.is_dir()).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let access = Descriptor::folder(&current_user()?)?;
    let attributes = access.attributes();
    for folder in missing.into_iter().rev() {
        // SAFETY: the path is zero-terminated, and `attributes` points into `access`, alive here.
        let made = check(unsafe { CreateDirectoryW(wide(folder).as_ptr(), &raw const attributes) });
        match made {
            // Another program was quicker.
            Err(err)
                if err.raw_os_error() == Some(ERROR_ALREADY_EXISTS.cast_signed())
                    && folder.is_dir() => {}
            made => made?,
        }
    }
    Ok(())
}

/// Who a folder's access list lets in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderAccess {
    /// The SIDs, besides the current user, the system and administrators, that the list grants
    /// something, or that own the folder and so could grant it to themselves.
    pub others: Vec<String>,
    /// Whether the list is the folder's own, so a change to the folder above cannot open it.
    pub protected: bool,
}

/// Read who may open `dir`.
///
/// # Errors
///
/// Returns the I/O error.
pub fn folder_access(dir: &Path) -> io::Result<FolderAccess> {
    let user = current_user()?;
    let (mut owner, mut list): (PSID, *mut ACL) = (null_mut(), null_mut());
    let mut raw: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: the path is zero-terminated; the pointers received point into `raw`, which `Local`
    // frees at the end.
    check_code(unsafe {
        GetNamedSecurityInfoW(
            wide(dir).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            null_mut(),
            &raw mut list,
            null_mut(),
            &raw mut raw,
        )
    })?;
    let _free = Local(raw);
    // SAFETY: all three were just received, and the list and the owner point into `raw`.
    let found = unsafe { read_access(raw, owner, list) }?;
    let mut named = found.granted;
    named.push(found.owner);
    let trusted = [user.as_str(), SYSTEM, ADMINISTRATORS, CREATOR_OWNER];
    named.retain(|sid| !trusted.contains(&sid.as_str()));
    named.sort_unstable();
    named.dedup();
    Ok(FolderAccess {
        others: named,
        protected: found.protected,
    })
}

/// What a descriptor says.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Access {
    pub(super) owner: String,
    /// The SIDs the list grants something.
    pub(super) granted: Vec<String>,
    pub(super) protected: bool,
}

/// # Safety
///
/// `raw` must be a valid descriptor, `owner` its owner and `list` its access list (null for none).
unsafe fn read_access(
    raw: PSECURITY_DESCRIPTOR,
    owner: PSID,
    list: *mut ACL,
) -> io::Result<Access> {
    let (mut control, mut revision) = (0, 0);
    // SAFETY: the caller vouches for `raw`.
    check(unsafe { GetSecurityDescriptorControl(raw, &raw mut control, &raw mut revision) })?;
    let mut granted = Vec::new();
    if list.is_null() {
        granted.push(EVERYONE.to_owned());
    } else {
        // SAFETY: the caller vouches for `list`.
        for index in 0..u32::from(unsafe { (*list).AceCount }) {
            let mut entry = null_mut();
            // SAFETY: `index` is below the list's count.
            check(unsafe { GetAce(list, index, &raw mut entry) })?;
            let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: every entry starts with the header.
            match unsafe { (*entry).Header.AceType } {
                kind if ALLOWS_NOTHING.contains(&kind) => {}
                ALLOWS => {
                    // SAFETY: an entry of this type is an `ACCESS_ALLOWED_ACE`, whose SID starts
                    // at `SidStart`.
                    let sid = unsafe { &raw mut (*entry).SidStart };
                    // SAFETY: as above.
                    granted.push(unsafe { sid_text(sid.cast()) }?);
                }
                // A conditional or object grant, which nothing of ours has: who it lets in is not
                // worked out, so it counts as anyone.
                _ => granted.push(EVERYONE.to_owned()),
            }
        }
    }
    Ok(Access {
        // SAFETY: the caller vouches for `owner`.
        owner: unsafe { sid_text(owner) }?,
        granted,
        protected: control & SE_DACL_PROTECTED != 0,
    })
}

/// Give the folder `dir`, and what in it inherits, the list [`create_private_dir`] gives.
///
/// # Errors
///
/// Returns the I/O error.
pub fn make_private(dir: &Path) -> io::Result<()> {
    let access = Descriptor::folder(&current_user()?)?;
    let (mut present, mut defaulted) = (0, 0);
    let mut list: *mut ACL = null_mut();
    // SAFETY: `access` is a valid descriptor, and the list received points into it.
    check(unsafe {
        GetSecurityDescriptorDacl(
            access.0.0,
            &raw mut present,
            &raw mut list,
            &raw mut defaulted,
        )
    })?;
    // SAFETY: the path is zero-terminated and `list` lives as long as `access`.
    check_code(unsafe {
        SetNamedSecurityInfoW(
            wide(dir).as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            list,
            null(),
        )
    })
}

/// Who owns, and may open, the kernel object (a pipe, say) behind `handle`.
pub(super) fn object_access(handle: BorrowedHandle<'_>) -> io::Result<Access> {
    let (mut owner, mut list): (PSID, *mut ACL) = (null_mut(), null_mut());
    let mut raw: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: the handle is open; the pointers received point into `raw`, which `Local` frees at
    // the end.
    check_code(unsafe {
        GetSecurityInfo(
            handle.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            null_mut(),
            &raw mut list,
            null_mut(),
            &raw mut raw,
        )
    })?;
    let _free = Local(raw);
    // SAFETY: all three were just received, and the list and the owner point into `raw`.
    unsafe { read_access(raw, owner, list) }
}
