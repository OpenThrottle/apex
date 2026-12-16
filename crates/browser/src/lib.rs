//! The dedicated browser profile (plan 01a25310): where a Chromium-family browser is installed, and
//! the one browser process `otd` runs on the profile folder.
//!
//! Chrome allows exactly one process per `--user-data-dir` (a second launch hands off to the running
//! one, or exits with code 21 on `SingletonLock`), so [`BrowserHost`] owns that process: it launches
//! it headed (headless is blocked by Cloudflare-protected sites), remembers it and reuses it while it
//! runs. Opening the browser again then asks the running one for a new window instead of failing.
//!
//! **Never reads the profile.** Cookies and tokens stay in the browser's folder; the only file read is
//! `DevToolsActivePort`, which holds a port number. Launch and discovery sit behind [`Launcher`] and
//! [`Finder`], so tests run without a browser.

#[cfg(feature = "cdp")]
pub mod cdp;
mod discover;
mod host;
#[cfg(feature = "cdp")]
pub mod tabs;

pub use discover::{Browser, Environment, Os, SystemFinder, candidates};
pub use host::{
    BrowserHost, Child, Error, Finder, LaunchArgs, Launcher, Mode, Opened, Status, SystemLauncher,
    debugging_port, launch_args,
};
