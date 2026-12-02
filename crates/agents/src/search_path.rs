//! The PATH agent CLIs are looked up on and run with (plan 1e360e4b).
//!
//! `otd` sets its process PATH once, before the async runtime starts. A PATH it learns later (the
//! login shell answering a background retry, or an `extra_path` change) cannot go into the process
//! environment while other threads may read it (`set_var` is unsafe in edition 2024), so it is
//! held here instead: [`current`] is what driver lookup reads, and [`host_env`] is the process
//! environment with that PATH in it, which every agent child is built from.

use std::ffi::{OsStr, OsString};
use std::sync::{PoisonError, RwLock};

/// The PATH adopted after start; `None` until something is adopted.
static ADOPTED: RwLock<Option<OsString>> = RwLock::new(None);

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

/// `vars` with PATH set to `path` (kept as it is when `path` is `None`).
fn with_path(
    mut vars: Vec<(OsString, OsString)>,
    path: Option<OsString>,
) -> Vec<(OsString, OsString)> {
    let Some(path) = path else {
        return vars;
    };
    match vars.iter_mut().find(|(name, _)| name == OsStr::new("PATH")) {
        Some((_, value)) => *value = path,
        None => vars.push(("PATH".into(), path)),
    }
    vars
}

#[cfg(test)]
mod tests {
    use super::*;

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
