//! The PATH agent CLIs are looked up on and run with (plan 1e360e4b).
//!
//! `otd` sets its process PATH once, before the async runtime starts. A PATH it learns later (the
//! login shell answering a background retry, or an `extra_path` change) cannot go into the process
//! environment while other threads may read it (`set_var` is unsafe in edition 2024), so it is
//! held here instead: [`current`] is what driver lookup reads, and [`host_env`] is the process
//! environment with that PATH in it, which every agent child is built from.
//!
//! `otd` listens before its login shell has answered (plan 1859ca43), starting from the PATH that
//! shell gave last time. Until the shell answers, the PATH is [`hold`] back: looking a CLI up and
//! starting one wait in [`settled`], so nothing is judged or run on a PATH about to be replaced.

use std::ffi::{OsStr, OsString};
use std::sync::{LazyLock, PoisonError, RwLock};
use std::time::Duration;

use tokio::sync::watch;

/// The PATH adopted after start; `None` until something is adopted.
static ADOPTED: RwLock<Option<OsString>> = RwLock::new(None);

/// Whether the PATH is settled; `false` while the first login-shell lookup is still running.
static SETTLED: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::channel(true).0);

/// The longest [`settled`] waits: longer than the lookup may take, so a hold nobody releases
/// delays an agent and never hangs it.
pub const HOLD_LIMIT: Duration = Duration::from_secs(15);

/// The PATH in use is about to be replaced: [`settled`] waits until [`release`].
pub fn hold() {
    SETTLED.send_replace(false);
}

/// The PATH is the one to use; everything waiting in [`settled`] goes on.
pub fn release() {
    SETTLED.send_replace(true);
}

/// Wait, at most [`HOLD_LIMIT`], until the PATH is no longer held back. Returns at once when it
/// is not.
pub async fn settled() {
    settled_within(HOLD_LIMIT).await;
}

async fn settled_within(limit: Duration) {
    let mut settled = SETTLED.subscribe();
    if tokio::time::timeout(limit, settled.wait_for(|settled| *settled))
        .await
        .is_err()
    {
        tracing::warn!("the PATH was held back too long; going on with the one in use");
    }
}

/// [`settled`] for a thread that may block and is not the async runtime's.
pub(crate) fn settled_blocking() {
    let started = std::time::Instant::now();
    while !*SETTLED.borrow() && started.elapsed() < HOLD_LIMIT {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Use `path` from now on for driver lookup and agent children.
pub fn adopt(path: impl Into<OsString>) {
    *ADOPTED.write().unwrap_or_else(PoisonError::into_inner) = Some(path.into());
}

/// The PATH to look CLIs up on: the adopted one, else the process's.
#[must_use]
pub fn current() -> Option<OsString> {
    ADOPTED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .or_else(|| std::env::var_os("PATH"))
}

/// This process's environment, with [`current`] as its PATH.
#[must_use]
pub fn host_env() -> Vec<(OsString, OsString)> {
    with_path(std::env::vars_os().collect(), current())
}

/// Whether `name` is the PATH's: Windows usually spells it `Path`.
fn is_path(name: &OsStr) -> bool {
    name == OsStr::new("PATH") || (cfg!(windows) && name.eq_ignore_ascii_case("PATH"))
}

/// `vars` with PATH set to `path` (kept as it is when `path` is `None`), and spelled so.
fn with_path(
    mut vars: Vec<(OsString, OsString)>,
    path: Option<OsString>,
) -> Vec<(OsString, OsString)> {
    let found = vars.iter_mut().find(|(name, _)| is_path(name));
    let Some(path) = path else {
        if let Some((name, _)) = found {
            *name = "PATH".into();
        }
        return vars;
    };
    match found {
        Some(var) => *var = ("PATH".into(), path),
        None => vars.push(("PATH".into(), path)),
    }
    vars
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_held_path_makes_lookups_wait_until_it_is_released() {
        settled().await;
        hold();
        let waiting = tokio::spawn(settled());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished(), "held: nothing goes on");
        release();
        waiting.await.expect("the wait ends");

        // A hold nobody releases only delays.
        hold();
        settled_within(Duration::from_millis(20)).await;
        release();
    }

    #[test]
    fn the_path_is_replaced_or_added() {
        let vars = vec![
            (OsString::from("HOME"), OsString::from("/h")),
            (OsString::from("PATH"), OsString::from("/old")),
        ];
        let got = with_path(vars.clone(), Some("/new".into()));
        assert_eq!(got[1], (OsString::from("PATH"), OsString::from("/new")));
        assert_eq!(with_path(vars.clone(), None), vars);
        let added = with_path(vars[..1].to_vec(), Some("/new".into()));
        assert_eq!(added.len(), 2);
    }
}
