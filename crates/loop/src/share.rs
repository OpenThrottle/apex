//! A share of the machine's cores for each running loop, so two loops building at once do not
//! starve each other (measured: two cold validations at once took 12 to 13.5 minutes uncapped and
//! 8.5 minutes each with half the cores apiece; one alone capped at half was 22 % slower).

use std::ffi::OsString;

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
