//! The simulator helper: shows one iOS Simulator's screen and sends it input, through Apple's private
//! CoreSimulator and SimulatorKit frameworks (docs/devices.md).
//!
//! It runs as a process of its own, because Apple may change those frameworks in any Xcode and a crash
//! in them must not take `otd` down. It is the same program as its parent, started with
//! [`SIMULATOR_HELPER_ARG`], so the two are always one version. They talk as `wire` says.

#[cfg(target_os = "macos")]
mod frames;
#[cfg(target_os = "macos")]
mod hid;
#[cfg(target_os = "macos")]
mod objc;
#[cfg(target_os = "macos")]
mod serve;
#[cfg(target_os = "macos")]
mod tree;
#[cfg(target_os = "macos")]
mod turn;

/// Starts the program as the helper; the simulator's UDID follows it.
pub const SIMULATOR_HELPER_ARG: &str = "--simulator-helper";

/// Be the helper for the simulator with this UDID until stdin closes. Call it first thing in `main`
/// when the program was started with [`SIMULATOR_HELPER_ARG`], then exit.
pub fn simulator_helper(udid: &str) {
    #[cfg(target_os = "macos")]
    serve::run(udid);
    #[cfg(not(target_os = "macos"))]
    eprintln!("the iOS Simulator {udid} needs macOS");
}
