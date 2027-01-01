//! Windows only: what keeps other users out where Unix has modes, hearing that the session ends, the
//! user's saved credentials, PATH and registry, starting `otd` at login and keeping it running, the app's
//! links and notifications, keeping the PC awake, and a file's hard links.
//!
//! All the calls into Windows that need `unsafe` for these are here, so the crates that use them
//! have none.

pub mod acl;
pub mod app;
pub mod credentials;
pub mod environment;
pub mod links;
pub mod login;
#[cfg(test)]
mod login_tests;
pub mod pipe;
pub mod power;
pub mod registry;
pub mod session;
pub mod shell;
pub mod supervisor;
#[cfg(test)]
mod tests;

/// `text` as the zero-terminated UTF-16 Windows takes.
fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt as _;
    text.as_ref().encode_wide().chain([0]).collect()
}
