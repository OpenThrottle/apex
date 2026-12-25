//! Making what `otd` starts yield to it: agent CLIs and loop gate commands run nicer than the
//! daemon, and on Linux with a high `oom_score_adj`, so that when memory runs out the kernel kills
//! one of them rather than `otd`. An unprivileged process cannot lower its own score, but it can
//! raise its children's. Both are set just after the spawn, and children inherit them.
//!
//! The `agents.niceness` setting is the niceness added; 0 turns both off ([`set_niceness`]).

use std::sync::atomic::{AtomicU8, Ordering};

/// The `oom_score_adj` of what `otd` starts (Linux). A score is only ever raised to it.
pub const OOM_SCORE_ADJ: i32 = 500;

/// The niceness added until the setting is read, the same as the setting's default.
const DEFAULT: u8 = 5;

static NICENESS: AtomicU8 = AtomicU8::new(DEFAULT);

/// Use `niceness` for processes started from now on; 0 leaves them as `otd` is.
pub fn set_niceness(niceness: u8) {
    NICENESS.store(niceness, Ordering::Relaxed);
}

/// The niceness added to processes started now.
pub fn niceness() -> u8 {
    NICENESS.load(Ordering::Relaxed)
}

/// Make the just-started `pid` yield to this process. With `group`, `pid` leads a process group
/// and whatever it already started is niced too. A failure (the process already exited) is logged.
pub fn yield_to_daemon(pid: u32, group: bool) {
    apply(pid, group, niceness());
}

/// [`yield_to_daemon`] with the niceness given.
fn apply(pid: u32, group: bool, niceness: u8) {
    if niceness == 0 {
        return;
    }
    #[cfg(unix)]
    renice(pid, group, niceness);
    #[cfg(target_os = "linux")]
    raise_oom_score(pid);
    #[cfg(not(unix))]
    let _ = (pid, group);
}

#[cfg(unix)]
fn renice(pid: u32, group: bool, niceness: u8) {
    use rustix::process::{Pid, getpriority_process, setpriority_pgrp, setpriority_process};
    let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return;
    };
    // Added to our own, so what is started is nicer than us however we were started.
    let target = match getpriority_process(None) {
        Ok(own) => (own + i32::from(niceness)).min(19),
        Err(error) => {
            tracing::debug!(%error, "could not read our niceness");
            return;
        }
    };
    let set = if group {
        setpriority_pgrp(Some(pid), target)
    } else {
        setpriority_process(Some(pid), target)
    };
    if let Err(error) = set {
        tracing::debug!(%error, "could not lower a child's priority");
    }
}

#[cfg(target_os = "linux")]
fn raise_oom_score(pid: u32) {
    let path = format!("/proc/{pid}/oom_score_adj");
    let current = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok());
    if current.is_some_and(|current| current >= OOM_SCORE_ADJ) {
        return;
    }
    if let Err(error) = std::fs::write(&path, OOM_SCORE_ADJ.to_string()) {
        tracing::debug!(%error, "could not raise a child's oom_score_adj");
    }
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use rustix::process::{Pid, getpriority_process};
    use std::os::unix::process::CommandExt as _;

    fn nice_of(pid: Option<u32>) -> i32 {
        let pid = pid.and_then(|pid| Pid::from_raw(i32::try_from(pid).unwrap()));
        getpriority_process(pid).unwrap()
    }

    #[cfg(target_os = "linux")]
    fn score_of(pid: u32) -> i32 {
        std::fs::read_to_string(format!("/proc/{pid}/oom_score_adj"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    /// The niceness and (Linux) score of a sleeping child after [`apply`].
    fn applied(group: bool, niceness: u8) -> (i32, Option<i32>) {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        apply(child.id(), group, niceness);
        let nice = nice_of(Some(child.id()));
        #[cfg(target_os = "linux")]
        let score = Some(score_of(child.id()));
        #[cfg(not(target_os = "linux"))]
        let score = None;
        child.kill().unwrap();
        child.wait().unwrap();
        (nice, score)
    }

    // Expected values are relative to our own: a loop gate runs these tests already niced.
    #[test]
    fn a_child_is_niced_and_offered_to_the_oom_killer() {
        for group in [true, false] {
            let (nice, score) = applied(group, DEFAULT);
            assert_eq!(nice, (nice_of(None) + 5).min(19));
            if let Some(score) = score {
                assert_eq!(score, score_of_self().max(OOM_SCORE_ADJ));
            }
        }
    }

    #[test]
    fn zero_leaves_a_child_as_we_are() {
        let (nice, score) = applied(true, 0);
        assert_eq!(nice, nice_of(None));
        if let Some(score) = score {
            assert_eq!(score, score_of_self());
        }
    }

    fn score_of_self() -> i32 {
        #[cfg(target_os = "linux")]
        return score_of(std::process::id());
        #[cfg(not(target_os = "linux"))]
        0
    }
}
