//! "Always allow in this repository" (plan 01a29438, decisions P2 and P3): a [`RuleSpec`] that
//! every thread of one repository is answered with, not only the thread it was made in.
//!
//! The kinds, shapes and "never" gates are a thread rule's ([`crate::chat_rule`]): the scopes here
//! are [`RuleSpec::scopes_for_request`]'s, so nothing a thread rule refuses can be saved. Two
//! things differ:
//!
//! * **A file or folder rule holds a path relative to its checkout**, so a rule made in one
//!   worktree covers the same file in the next. A file outside every checkout of the thread forms
//!   none, and neither does "any file in" the checkout's root.
//! * **A request belongs to one repository, or to none.** It is the repository of the checkout the
//!   request's path or working folder is in. A request that names neither is the thread's only
//!   repository's; in a thread with several, it cannot be told, so no rule covers it and the user
//!   is asked.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{RepositoryId, RepositoryRuleId, RuleKind, RuleSpec, UnixMillis};

/// The tools whose target is a file's path.
const FILE_TOOLS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit", "Read"];
/// The input fields that name the folder a call works in, or the path it works on.
const PLACE_FIELDS: &[&str] = &[
    "file_path",
    "notebook_path",
    "path",
    "cwd",
    "workdir",
    "working_directory",
];

/// One checkout a thread works in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadCheckout {
    pub repository_id: RepositoryId,
    /// Absolute and normalized.
    pub path: String,
}

/// A rule of one repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryRule {
    pub id: RepositoryRuleId,
    pub repository_id: RepositoryId,
    #[serde(flatten)]
    pub spec: RuleSpec,
    pub created_at: UnixMillis,
}

/// What "Always allow in this repository" can save for one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryScopes {
    pub repository_id: RepositoryId,
    /// Narrowest first, never empty.
    pub scopes: Vec<RuleSpec>,
    /// The index in `scopes` of the one saved when none is picked.
    pub default_scope: usize,
}

/// `path` relative to `root`, when it is inside it. Empty for `root` itself.
fn relative<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    if path == root {
        return Some("");
    }
    path.strip_prefix(root.trim_end_matches('/'))?
        .strip_prefix('/')
}

/// The innermost checkout `path` is in.
fn checkout_of<'a>(path: &str, checkouts: &'a [ThreadCheckout]) -> Option<&'a ThreadCheckout> {
    if path.split('/').any(|part| part == "..") {
        return None;
    }
    checkouts
        .iter()
        .filter(|checkout| relative(path, &checkout.path).is_some())
        .max_by_key(|checkout| checkout.path.len())
}

/// The repository a request with `input` is in, or none when it cannot be told.
fn repository_of(input: &Value, checkouts: &[ThreadCheckout]) -> Option<RepositoryId> {
    let mut places = PLACE_FIELDS
        .iter()
        .filter_map(|key| input.get(*key).and_then(Value::as_str))
        .map(crate::slashed)
        // `\x` and `C:x` are absolute enough to leave the checkout, and are in none.
        .filter(|place| place.starts_with(['/', '\\']) || crate::has_drive(place))
        .peekable();
    if places.peek().is_none() {
        let first = checkouts.first()?.repository_id;
        return checkouts
            .iter()
            .all(|checkout| checkout.repository_id == first)
            .then_some(first);
    }
    let mut found = None;
    for place in places {
        let id = checkout_of(&place, checkouts)?.repository_id;
        if found.is_some_and(|other| other != id) {
            return None;
        }
        found = Some(id);
    }
    found
}

/// Whether `spec` holds a file's or folder's path.
fn holds_path(spec: &RuleSpec) -> bool {
    matches!(spec.kind, RuleKind::Target | RuleKind::Folder)
        && FILE_TOOLS.contains(&spec.tool.as_str())
}

impl RepositoryScopes {
    /// What can be saved for a request of `tool` with `input` in a thread working in `checkouts`.
    /// None when a thread rule is refused too, or the request's repository cannot be told.
    /// `blocked_path` as in [`RuleSpec::for_request`].
    #[must_use]
    pub fn for_request(
        tool: &str,
        input: &Value,
        blocked_path: Option<&str>,
        checkouts: &[ThreadCheckout],
    ) -> Option<Self> {
        let default = RuleSpec::for_request(tool, input, blocked_path)?;
        let repository_id = repository_of(input, checkouts)?;
        let own = |spec: RuleSpec| {
            if !holds_path(&spec) {
                return Some(spec);
            }
            let checkout = checkout_of(&spec.value, checkouts)?;
            let value = relative(&spec.value, &checkout.path)?;
            (!value.is_empty()).then(|| RuleSpec {
                value: value.to_owned(),
                ..spec.clone()
            })
        };
        let default = own(default)?;
        let scopes: Vec<RuleSpec> = RuleSpec::scopes_for_request(tool, input, blocked_path)
            .into_iter()
            .filter_map(own)
            .collect();
        let default_scope = scopes.iter().position(|scope| *scope == default)?;
        Some(Self {
            repository_id,
            scopes,
            default_scope,
        })
    }
}

impl RepositoryRule {
    /// Whether a request of `tool` with `input`, in a thread working in `checkouts`, is in this
    /// rule's repository and covered by it.
    #[must_use]
    pub fn matches(
        &self,
        tool: &str,
        input: &Value,
        blocked_path: Option<&str>,
        checkouts: &[ThreadCheckout],
    ) -> bool {
        if repository_of(input, checkouts) != Some(self.repository_id) {
            return false;
        }
        if !holds_path(&self.spec) {
            return self.spec.matches(tool, input, blocked_path);
        }
        // The stored path is read against each checkout the thread has of the repository.
        checkouts
            .iter()
            .filter(|checkout| checkout.repository_id == self.repository_id)
            .any(|checkout| {
                let root = checkout.path.trim_end_matches('/');
                RuleSpec {
                    value: format!("{root}/{}", self.spec.value),
                    ..self.spec.clone()
                }
                .matches(tool, input, blocked_path)
            })
    }

    /// The rule text, as [`RuleSpec::subject`] words it.
    #[must_use]
    pub fn subject(&self) -> String {
        self.spec.subject()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn checkout(repository_id: RepositoryId, path: &str) -> ThreadCheckout {
        ThreadCheckout {
            repository_id,
            path: path.to_owned(),
        }
    }

    fn rule(repository_id: RepositoryId, spec: RuleSpec) -> RepositoryRule {
        RepositoryRule {
            id: RepositoryRuleId::new_v7(),
            repository_id,
            spec,
            created_at: UnixMillis(0),
        }
    }

    fn offered(tool: &str, input: &Value, at: &[ThreadCheckout]) -> Vec<String> {
        RepositoryScopes::for_request(tool, input, None, at)
            .map(|found| found.scopes.into_iter().map(|s| s.value).collect())
            .unwrap_or_default()
    }

    #[test]
    fn a_file_rule_is_relative_and_follows_the_repository_into_another_worktree() {
        let apex = RepositoryId::new_v7();
        let here = [checkout(apex, "/w/one")];
        let edit = json!({ "file_path": "/w/one/src/a.rs" });
        let found = RepositoryScopes::for_request("Edit", &edit, None, &here).expect("scopes");
        assert_eq!(offered("Edit", &edit, &here), ["src/a.rs", "src"]);
        assert_eq!(found.scopes[found.default_scope].value, "src/a.rs");

        let file = rule(apex, found.scopes[0].clone());
        let folder = rule(apex, found.scopes[1].clone());
        let there = [checkout(apex, "/w/two")];
        let same = json!({ "file_path": "/w/two/src/a.rs" });
        let sibling = json!({ "file_path": "/w/two/src/b.rs" });
        assert!(file.matches("Edit", &same, None, &there));
        assert!(!file.matches("Edit", &sibling, None, &there));
        assert!(folder.matches("Edit", &sibling, None, &there));
        assert!(!folder.matches("Write", &sibling, None, &there));
        // The old worktree's path is not this thread's.
        assert!(!file.matches("Edit", &edit, None, &there));

        let other = [checkout(RepositoryId::new_v7(), "/w/other")];
        let theirs = json!({ "file_path": "/w/other/src/a.rs" });
        assert!(!file.matches("Edit", &theirs, None, &other));
        assert!(!folder.matches("Edit", &theirs, None, &other));
    }

    #[test]
    fn a_path_outside_the_checkout_and_the_checkout_root_form_nothing_wider() {
        let here = [checkout(RepositoryId::new_v7(), "/w/one")];
        let outside = json!({ "file_path": "/etc/hosts" });
        assert!(offered("Edit", &outside, &here).is_empty());
        let climbing = json!({ "file_path": "/w/one/../two/a.rs" });
        assert!(offered("Edit", &climbing, &here).is_empty());
        let top = json!({ "file_path": "/w/one/Cargo.toml" });
        assert_eq!(offered("Edit", &top, &here), ["Cargo.toml"]);
    }

    #[test]
    fn a_windows_path_is_judged_like_any_other() {
        let here = [checkout(RepositoryId::new_v7(), "C:/w/one")];
        for inside in [r"c:\w\one\src\a.rs", "C:/w/one/src/a.rs"] {
            let edit = json!({ "file_path": inside });
            assert_eq!(offered("Edit", &edit, &here), ["src/a.rs", "src"]);
        }
        for outside in [
            r"C:\Windows\a",
            r"C:\w\one\..\two\a",
            r"\\pc\w\one\a",
            r"\w\one\a",
            r"C:a",
        ] {
            let edit = json!({ "file_path": outside });
            assert!(offered("Edit", &edit, &here).is_empty(), "{outside}");
            let run = json!({ "command": "cargo test", "cwd": outside });
            assert!(offered("Bash", &run, &here).is_empty(), "{outside}");
        }
    }

    #[test]
    fn a_command_is_the_threads_only_repository_or_cannot_be_told() {
        let (apex, web) = (RepositoryId::new_v7(), RepositoryId::new_v7());
        let one = [checkout(apex, "/w/apex")];
        let both = [checkout(apex, "/t/apex"), checkout(web, "/t/web")];
        let test = json!({ "command": "cargo test" });
        let found = RepositoryScopes::for_request("Bash", &test, None, &one).expect("scopes");
        let family = rule(apex, found.scopes[found.default_scope].clone());
        assert!(family.matches("Bash", &test, None, &one));
        assert!(!family.matches("Bash", &test, None, &[checkout(web, "/w/web")]));
        // Several repositories and no working folder: ask.
        assert!(!family.matches("Bash", &test, None, &both));
        assert!(RepositoryScopes::for_request("Bash", &test, None, &both).is_none());
        // With one, only the repository it is in.
        let in_apex = json!({ "command": "cargo test", "workdir": "/t/apex/crates" });
        let in_web = json!({ "command": "cargo test", "workdir": "/t/web" });
        assert!(family.matches("Bash", &in_apex, None, &both));
        assert!(!family.matches("Bash", &in_web, None, &both));
        // A working folder outside the thread is nobody's.
        let elsewhere = json!({ "command": "cargo test", "cwd": "/tmp" });
        assert!(!family.matches("Bash", &elsewhere, None, &one));
    }

    #[test]
    fn what_a_thread_rule_refuses_a_repository_rule_refuses() {
        let here = [checkout(RepositoryId::new_v7(), "/w/one")];
        for input in [
            json!({ "command": "rm -rf build" }),
            json!({ "command": "cargo test && sudo ls" }),
            json!({ "command": "cargo test", "dangerouslyDisableSandbox": true }),
        ] {
            assert!(offered("Bash", &input, &here).is_empty(), "{input}");
        }
        let ls = json!({ "command": "ls" });
        assert!(RepositoryScopes::for_request("Bash", &ls, Some("/etc"), &here).is_none());
        assert!(offered("ExitPlanMode", &json!({ "plan": "x" }), &here).is_empty());
    }
}
