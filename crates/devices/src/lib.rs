//! The devices this machine can show (plan 01a2a1bd): iOS Simulators, Android emulators and Android
//! phones connected over `adb`. This crate finds the platform tools, lists the devices as one
//! [`HostDevice`] type, and boots, attaches to and shuts them down.
//! [`DeviceHost::open`] connects to a running one's [`Screen`]: JPEG frames while someone watches, and
//! [`Input`] back. [`DeviceHost::controls`], `change` and `inspect` are for its settings and the app in
//! front. How each platform does that is in docs/devices.md.
//!
//! It drives `xcrun simctl`, `emulator` and `adb` directly and installs nothing. A machine without
//! Xcode or the Android SDK is a normal state: [`DeviceHost::list`] returns no devices of that kind and
//! a [`ToolStatus`] saying what to install, never an error.
//!
//! **Other machines.** [`DeviceHosts`] has this machine's [`DeviceHost`] and one for each machine added over
//! SSH. The only difference is under them: the same commands go through `ssh` (`ssh.rs`), and one script
//! looks for the tools there and says which of otd's helpers are missing (`remote.rs`).
//!
//! **Simlock pools.** [`DeviceHosts`] also has the devices of Simlock gateways, which lease them for a while
//! (`simlock.rs`, alpha).
//!
//! **Helpers.** otd's own programs on devices and other machines have one pinned version each, and are
//! updated before they are used (`helpers.rs`).
//!
//! Finding the tools sits behind [`Finder`] and running them behind [`Runner`], so tests never run a
//! real one. Not to be confused with `ot_domain::Device`, a phone paired with `otd`.

mod android;
mod controls;
mod device;
mod discover;
mod fake;
mod helpers;
mod host;
mod input;
mod machines;
mod remote;
mod run;
mod screen;
mod server;
mod simctl;
mod simlock;
mod simulator;
mod ssh;
mod wire;

pub use controls::{
    Access, Change, Choice, Control, Controls, Element, Inspection, Permission, Setting, Value,
};
pub use device::{
    DeviceId, DeviceKind, DeviceState, HostDevice, HostDeviceId, InvalidId, PoolDevice,
};
pub use discover::{
    Environment, Finder, Helpers, Os, Requirement, SystemFinder, ToolState, ToolStatus, Tools,
};
pub use helpers::{Helper, HelperState, HelperStatus, MachineVersions, ToolVersion};
pub use host::{DeviceHost, Error, Listing};
pub use input::{Button, Input, Key, Modifiers, Rotation, TouchPhase};
pub use machines::{DeviceHosts, Machine};
pub use ot_ssh::Target;
pub use remote::{Check, Reached};
pub use run::{BoxFuture, Connection, Invocation, Output, Runner, Started, SystemRunner, ToolFile};
pub use screen::{Frame, FrameSize, Screen, Viewer};
pub use simlock::{PoolAddress, PoolStatus, PoolToken};
pub use simulator::{SIMULATOR_HELPER_ARG, simulator_helper};
