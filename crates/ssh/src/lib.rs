//! SSH hosts (plan 01a2a1cb, R9): another computer reached with the system `ssh` and the user's own
//! `~/.ssh/config`, so keys, agents, `ProxyJump` and 2FA all behave as they do in a terminal.
//!
//! A leaf crate: it runs `ssh` and nothing else of OpenThrottle's.
//!
//! - [`Target`]: a host alias or `user@host[:port]`, checked so it can never be read as an option.
//! - [`Ssh`]: the runner. The first connection is made by the user in a terminal ([`Ssh::login`]),
//!   so passwords, passphrases and one-time codes work; it leaves a `ControlMaster` socket in a
//!   0700 folder that lives for [`CONTROL_PERSIST`]. Every later command ([`Ssh::run`]) reuses it in
//!   batch mode, which never asks anything and never stores a secret.
//! - [`runtime`]: checks the `otd` on the host, installs a matching release build when it is
//!   missing or differs (verified against the release's `SHA256SUMS` before a byte is sent), starts
//!   it, and reads a device token made there.
//! - [`address`]: how a host is written in a linked machine's address list (`ssh://…`), which the
//!   client's route connector dials by opening a forward ([`Ssh::forward`]).

mod aliases;
mod forward;
mod release;
pub mod runtime;
mod ssh;
mod target;

pub use aliases::config_aliases;
pub use forward::{CONTROL_DIR_ENV, default_control_dir, forward_for};
pub use release::{Archive, Platform, ReleaseError, ReleaseSource, sha256_hex, verify_checksum};
pub use ssh::{CONTROL_PERSIST, Ssh, SshError, free_local_port, shell_quote};
pub use target::{SCHEME, Target, TargetError, address, parse_address};
