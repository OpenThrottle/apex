//! `process_group` where there are no process groups to signal.

use std::process::{Child, Command};

/// Nothing to set: see the module.
pub(crate) fn own_group(command: &mut Command) -> &mut Command {
    command
}

/// Nothing outlives `cargo xtask` here to be found again: see the module.
pub(crate) fn register(_child: &Child) {}

/// Kill the child, on Windows with what it started, and reap it.
pub(crate) fn kill_group(child: &mut Child) {
    #[cfg(windows)]
    ot_platform::process::kill_with_children(child.id());
    let _ = child.kill();
    let _ = child.wait();
}
