//! Whether a run's arguments can be handed to a new process at all. Most CLIs take the prompt as
//! an argument, and the OS limits what a process may be started with: macOS the total of arguments
//! and environment (`ARG_MAX`, 1 MiB), Linux that too and each single string (`MAX_ARG_STRLEN`,
//! 128 KiB), Windows its one command line (32,767 characters).

use std::ffi::OsStr;

use crate::{AgentDriver, CommandSpec, child_env};

/// The most one argument or variable may be, its terminating NUL included.
pub const MAX_ONE_BYTES: usize = if cfg!(target_os = "linux") {
    128 * 1024
} else {
    MAX_TOTAL_BYTES
};

/// The most the arguments and environment may come to, with room left for what a CLI adds when it
/// starts itself again (a wrapper script, a `node` shim).
pub const MAX_TOTAL_BYTES: usize = if cfg!(windows) {
    32_000
} else {
    (1024 - 64) * 1024
};

/// The bytes a string takes: itself, its NUL and the pointer to it.
fn cost(text: &OsStr) -> usize {
    text.len() + 1 + size_of::<usize>()
}

/// Whether `spec` can be started as [`crate::process::run`] starts it for `driver`: its program,
/// arguments and allowlisted environment.
#[must_use]
pub fn arguments_fit(driver: &dyn AgentDriver, spec: &CommandSpec) -> bool {
    let env = child_env::current(driver.host_env(), &spec.env);
    let vars = env.vars.iter().map(|(name, value)| {
        // `name=value`.
        name.len() + 1 + cost(value)
    });
    let args = std::iter::once(spec.program.as_os_str())
        .chain(spec.args.iter().map(AsRef::as_ref))
        .map(cost);
    fits(args.chain(vars))
}

fn fits(costs: impl Iterator<Item = usize>) -> bool {
    let mut total = 0;
    for one in costs {
        if one > MAX_ONE_BYTES {
            return false;
        }
        total += one;
    }
    total <= MAX_TOTAL_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_total_and_each_string_are_bounded() {
        assert!(fits([100, 200].into_iter()));
        assert!(!fits([MAX_ONE_BYTES + 1].into_iter()));
        assert!(!fits(std::iter::repeat_n(64 * 1024, 17)));
    }
}
