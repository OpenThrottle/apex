//! The trace span of one git command (OT plan 01a2d21b): its subcommand and how it ended, never an
//! argument, a folder or what it printed.

use std::process::{ExitStatus, Output};

use ot_trace::Ending;
use tracing::field::Empty;

/// The subcommands a span names; any other is `other`, so an argument can never pass for one.
const SUBCOMMANDS: &[&str] = &[
    "add",
    "am",
    "apply",
    "archive",
    "bisect",
    "blame",
    "branch",
    "bundle",
    "cat-file",
    "check-attr",
    "check-ignore",
    "check-ref-format",
    "checkout",
    "checkout-index",
    "cherry",
    "cherry-pick",
    "clean",
    "clone",
    "commit",
    "commit-tree",
    "config",
    "count-objects",
    "describe",
    "diff",
    "diff-files",
    "diff-index",
    "diff-tree",
    "fetch",
    "for-each-ref",
    "format-patch",
    "fsck",
    "gc",
    "grep",
    "hash-object",
    "hook",
    "init",
    "interpret-trailers",
    "log",
    "ls-files",
    "ls-remote",
    "ls-tree",
    "maintenance",
    "merge",
    "merge-base",
    "merge-file",
    "merge-tree",
    "mktree",
    "mv",
    "name-rev",
    "notes",
    "pack-refs",
    "patch-id",
    "prune",
    "pull",
    "push",
    "range-diff",
    "read-tree",
    "rebase",
    "reflog",
    "remote",
    "repack",
    "reset",
    "restore",
    "rev-list",
    "rev-parse",
    "revert",
    "rm",
    "shortlog",
    "show",
    "show-ref",
    "sparse-checkout",
    "stash",
    "status",
    "submodule",
    "switch",
    "symbolic-ref",
    "tag",
    "update-index",
    "update-ref",
    "var",
    "verify-commit",
    "version",
    "worktree",
    "write-tree",
];

/// The first word of `args` that is no option, if it is a subcommand of git.
fn subcommand(args: &[&str]) -> &'static str {
    let mut args = args.iter();
    while let Some(&arg) = args.next() {
        if arg == "-c" || arg == "-C" {
            args.next();
        } else if !arg.starts_with('-') {
            return SUBCOMMANDS
                .iter()
                .find(|known| **known == arg)
                .map_or("other", |known| known);
        }
    }
    "other"
}

/// The span of a git command that is running. Dropped before it was told the end, the command was
/// cancelled.
#[derive(Debug)]
pub struct GitSpan(Ending);

impl GitSpan {
    pub fn new(args: &[&str]) -> Self {
        Self(Ending::new(tracing::info_span!(
            "git",
            git.subcommand = subcommand(args),
            outcome = Empty,
            error_code = Empty,
        )))
    }

    /// It ran to an exit. An exit of 1 that printed nothing is git answering no (`diff --quiet`,
    /// `rev-parse --verify -q`, `config --get`), not a failure; `silent` says it printed nothing.
    pub fn exited(self, status: ExitStatus, silent: bool) {
        match status.code() {
            Some(0) => self.0.ok(),
            Some(1) if silent => self.0.ok(),
            Some(code) => self.0.error(&format!("exit_{code}")),
            None => self.0.error("signal"),
        }
    }

    /// [`Self::exited`] for a command whose output was collected, or that could not be run.
    pub fn output(self, output: &std::io::Result<Output>) {
        match output {
            Ok(output) => self.exited(
                output.status,
                output.stdout.is_empty() && output.stderr.is_empty(),
            ),
            Err(_) => self.failed("spawn"),
        }
    }

    pub fn failed(self, code: &str) {
        self.0.error(code);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_subcommand_of_git_is_named() {
        assert_eq!(subcommand(&["status", "--porcelain"]), "status");
        assert_eq!(
            subcommand(&["-c", "user.name=a", "commit", "-m", "x"]),
            "commit"
        );
        assert_eq!(subcommand(&["--no-pager", "log", "main"]), "log");
        assert_eq!(subcommand(&["secret-branch"]), "other");
        assert_eq!(subcommand(&[]), "other");
    }
}
