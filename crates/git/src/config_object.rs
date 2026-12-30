//! A JSON object of a committed config file. All four parsers read their keys through
//! [`ConfigObject::get`], so a test can record what each one reads and compare it with the file's
//! published schema (`schema_tests`).

use serde_json::{Map, Value};

/// The key that names a file's JSON schema for editors. Every file may have it at the top level;
/// nothing reads it.
pub(crate) const SCHEMA_KEY: &str = "$schema";

pub(crate) struct ConfigObject<'a> {
    map: &'a Map<String, Value>,
    /// Where it is in the file: empty at the top, else such as `worktree` or `actions[]`.
    #[cfg(test)]
    path: &'static str,
}

impl<'a> ConfigObject<'a> {
    /// `value` as an object, `None` when it is something else. `path` is where it is in the file:
    /// empty at the top level, a key, or a key and `[]` for an entry of an array.
    pub(crate) fn new(value: &'a Value, path: &'static str) -> Option<Self> {
        #[cfg(not(test))]
        let _ = path;
        Some(Self {
            map: value.as_object()?,
            #[cfg(test)]
            path,
        })
    }

    pub(crate) fn get(&self, key: &str) -> Option<&'a Value> {
        #[cfg(test)]
        record::add(self.path, key);
        self.map.get(key)
    }

    /// The keys that are not in `known`, in order.
    pub(crate) fn unknown_keys(&self, known: &[&str]) -> impl Iterator<Item = &'a str> {
        self.map
            .keys()
            .map(String::as_str)
            .filter(move |key| !known.contains(key))
    }
}

/// Which keys were read on this thread, as paths such as `worktree.submodules`.
#[cfg(test)]
pub(crate) mod record {
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    thread_local! {
        static READ: RefCell<BTreeSet<String>> = const { RefCell::new(BTreeSet::new()) };
    }

    pub(super) fn add(path: &str, key: &str) {
        let read = if path.is_empty() {
            key.to_owned()
        } else {
            format!("{path}.{key}")
        };
        READ.with_borrow_mut(|keys| keys.insert(read));
    }

    /// What was read since the last call.
    pub(crate) fn take() -> BTreeSet<String> {
        READ.take()
    }
}
