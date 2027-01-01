//! What `otd` does differently on each system: the checks on where it lives, and being told to stop.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(crate) use unix::{check_socket_path, secure_data_dir, termination};
#[cfg(windows)]
pub(crate) use windows::{check_socket_path, secure_data_dir, termination};
