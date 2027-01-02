//! What differs between operating systems and more than one crate needs (plan 01a291c5).
//!
//! A leaf: `std` alone, with the system's own calls (`nix` on Unix, `windows-sys` and tokio on Windows). A difference only one crate has stays in that crate, in a module of its
//! own.

/// An absolute path for a test to make up: a literal such as `/w/app`, with a drive in front on
/// Windows.
#[macro_export]
#[cfg(windows)]
macro_rules! abs {
    ($path:literal) => {
        concat!("C:", $path)
    };
}

/// An absolute path for a test to make up: a literal such as `/w/app`, with a drive in front on
/// Windows.
#[macro_export]
#[cfg(not(windows))]
macro_rules! abs {
    ($path:literal) => {
        $path
    };
}

pub mod files;
mod home;
pub mod process;
pub mod program;
pub mod shell;
pub mod supervise;
#[cfg(windows)]
pub mod windows;

pub use home::{HOME_VAR, home_dir, home_from};
