//! A share of the machine's cores for each loop running a gate, so two loops building at once do
//! not starve each other (measured: two cold validations at once took 12 to 13.5 minutes uncapped
//! and 8.5 minutes each with half the cores apiece; one alone capped at half was 22 % slower).
//! Only loops inside a validation or final command count: a loop in an agent turn uses almost no
//! local CPU, so it must not halve the cores of the loop that is in its gate (plan 01a284ec).

use std::sync::atomic::{AtomicUsize, Ordering};

use std::ffi::OsString;

/// The gates (validation and final command lists) running now, in this process.
static GATES: AtomicUsize = AtomicUsize::new(0);

/// Counts one loop as in a gate while it lives.
pub(crate) struct GateGuard(());

impl GateGuard {
    pub(crate) fn enter() -> Self {
        GATES.fetch_add(1, Ordering::Relaxed);
        Self(())
    }
}

impl Drop for GateGuard {
    fn drop(&mut self) {
        GATES.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The gates running now in this process.
pub fn gates_running() -> usize {
    GATES.load(Ordering::Relaxed)
}

/// How many gates compete for the cores. A caller in a gate is already counted; an agent turn
/// may build too, so it counts as one more.
pub(crate) fn competing(in_gate: bool) -> usize {
    competing_with(GATES.load(Ordering::Relaxed), in_gate)
}

fn competing_with(gates: usize, in_gate: bool) -> usize {
    gates + usize::from(!in_gate)
}

/// How many build jobs cargo runs.
pub(crate) const BUILD_JOBS: &str = "CARGO_BUILD_JOBS";
/// How many test threads nextest runs.
pub(crate) const TEST_THREADS: &str = "NEXTEST_TEST_THREADS";

/// The cores each of `running` loop runs gets out of `cores`: `max(1, cores / running)`, and
/// `None` when the run is alone (or none is counted), which is never capped.
pub(crate) fn core_share(cores: usize, running: usize) -> Option<usize> {
    (running > 1).then(|| (cores / running).max(1))
}

/// The variables that give a command or agent `share` cores, leaving out any the child would
/// already get from `existing` (the user's own value wins).
pub(crate) fn share_env(
    share: Option<usize>,
    existing: &[(OsString, OsString)],
) -> Vec<(OsString, OsString)> {
    let Some(share) = share else {
        return Vec::new();
    };
    [BUILD_JOBS, TEST_THREADS]
        .into_iter()
        .filter(|name| !existing.iter().any(|(set, _)| set == name))
        .map(|name| (name.into(), share.to_string().into()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_alone_is_not_capped() {
        assert_eq!(core_share(10, 1), None);
        assert_eq!(core_share(10, 0), None);
    }

    #[test]
    fn an_agent_turn_does_not_cap_a_lone_gate() {
        // Two loops in agent turns, one in its gate: the gate's count is 1, so no cap.
        assert_eq!(competing_with(1, true), 1);
        assert_eq!(core_share(10, competing_with(1, true)), None);
        // An agent turn beside two gates counts as a third builder.
        assert_eq!(competing_with(2, false), 3);
    }

    #[test]
    fn gate_guards_count_and_release() {
        let before = competing(true);
        let a = GateGuard::enter();
        let b = GateGuard::enter();
        assert_eq!(competing(true), before + 2);
        drop((a, b));
        assert_eq!(competing(true), before);
    }

    #[test]
    fn loops_split_the_cores() {
        assert_eq!(core_share(10, 2), Some(5));
        assert_eq!(core_share(10, 3), Some(3));
        assert_eq!(core_share(10, 16), Some(1));
    }

    #[test]
    fn the_users_value_is_left_alone() {
        let set = [(OsString::from(BUILD_JOBS), OsString::from("2"))];
        assert_eq!(
            share_env(Some(5), &set),
            vec![(OsString::from(TEST_THREADS), OsString::from("5"))]
        );
        assert!(share_env(None, &[]).is_empty());
    }
}
