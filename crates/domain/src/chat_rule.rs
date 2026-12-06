//! "Always allow in this thread" rules (plan threads-ux-round).
//!
//! A rule is what the user agreed to on a permission card: the card's own request, no wider. The
//! daemon forms it from the stored request ([`ChatRule::spec_for`]), never from text a client
//! sends, and answers a later request of the same chat with it only when [`RuleSpec::matches`].
//! The card's button and the properties column read the same [`RuleSpec::subject`], so the words
//! shown are the rule that is applied.
//!
//! # What a rule covers
//!
//! * **A command family** ([`RuleKind::Command`]): a shell command of a known subcommand program
//!   (`cargo`, `git`, `npm`, ...) is the program and its subcommand as shown, `cargo test`. It
//!   matches a command that starts with exactly those two words and is a *simple* command
//!   afterwards: words of letters, digits and `_ - . / : = @ % + ,` separated by single spaces, so
//!   no pipe, `;`, `&&`, redirection, substitution, quote or glob can ride along. `cargo test -p
//!   foo` matches; `cargo test && rm x`, `cargo publish` and `cargo -q test` do not.
//! * **An exact command** ([`RuleKind::ExactCommand`]): every other command (an unknown program, a
//!   compound line, a risky subcommand such as `git push` or `npm run`, a program given by path) is
//!   the command as shown, up to 120 characters on one line, and matches only that same command.
//! * **Never**: a command with a destructive word anywhere in it (`rm`, `mv`, `sudo`, `kill`,
//!   `chmod`, ...) forms no rule, and neither does a request that asks to run unsandboxed or that
//!   needs a path outside the thread's folders.
//! * **A target** ([`RuleKind::Target`]): the file tools (`Edit`, `Write`, `MultiEdit`,
//!   `NotebookEdit`, `Read`) and `WebFetch` are the tool plus the exact absolute path or URL.
//! * **An input** ([`RuleKind::Input`]): any other tool is the tool plus its exact input.
//!
//! A rule's tool must equal the request's tool, so an `Edit` rule never allows a `Write`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ChatId, ChatRuleId, UnixMillis};

/// Longest command an exact rule is formed for.
const EXACT_COMMAND_MAX: usize = 120;
/// Longest input an input rule is formed for.
const INPUT_MAX: usize = 300;

/// Programs whose first word after the name is a subcommand: `cargo test`, `git status`.
const SUBCOMMAND_PROGRAMS: &[&str] = &[
    "cargo",
    "git",
    "npm",
    "pnpm",
    "yarn",
    "bun",
    "make",
    "swift",
    "xcodebuild",
    "go",
    "uv",
    "pip",
    "pip3",
    "brew",
    "rustup",
    "just",
    "deno",
];

/// Subcommands that run arbitrary scripts, change history or the machine, publish or delete. A
/// command with one of them is an exact rule, never a family.
const RISKY_SUBCOMMANDS: &[&str] = &[
    "run",
    "exec",
    "dlx",
    "x",
    "install",
    "i",
    "add",
    "remove",
    "rm",
    "uninstall",
    "publish",
    "push",
    "reset",
    "clean",
    "rebase",
    "checkout",
    "switch",
    "restore",
    "branch",
    "tag",
    "stash",
    "worktree",
    "remote",
    "config",
    "merge",
    "cherry-pick",
    "revert",
    "commit",
    "login",
    "logout",
    "delete",
    "destroy",
    "apply",
    "deploy",
    "up",
    "down",
    "kill",
    "prune",
    "rmi",
    "system",
    "update",
    "upgrade",
    "yank",
    "owner",
    "init",
    "link",
    "unlink",
    "cache",
    "fix",
    "filter-branch",
    "gc",
    "reflog",
    "update-ref",
    "submodule",
    "am",
    "pull",
    "auth",
    "release",
    "bump",
    "patch",
    "set",
    "unset",
    "edit",
    "replace",
    "generate",
];

/// Words that make a command refuse a rule wherever they appear.
const DESTRUCTIVE: &[&str] = &[
    "rm",
    "rmdir",
    "mv",
    "dd",
    "sudo",
    "su",
    "doas",
    "chmod",
    "chown",
    "chgrp",
    "kill",
    "killall",
    "pkill",
    "shred",
    "truncate",
    "mkfs",
    "diskutil",
    "launchctl",
    "eval",
    "exec",
    "xargs",
    "trash",
    "unlink",
    "srm",
];

/// Tools that are decisions of their own, never allowed ahead of time.
const NEVER_ALLOWED: &[&str] = &["ExitPlanMode", "EnterPlanMode", "AskUserQuestion"];

/// What a rule matches on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleKind {
    /// A program and its subcommand: `cargo test`.
    Command,
    /// One command, whole.
    ExactCommand,
    /// An exact path or URL.
    Target,
    /// An exact tool input.
    Input,
}

impl RuleKind {
    /// The stored `kind` column.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::ExactCommand => "exactCommand",
            Self::Target => "target",
            Self::Input => "input",
        }
    }

    /// The kind a stored column names.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "command" => Some(Self::Command),
            "exactCommand" => Some(Self::ExactCommand),
            "target" => Some(Self::Target),
            "input" => Some(Self::Input),
            _ => None,
        }
    }
}

/// What a rule allows, apart from whose it is.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleSpec {
    pub tool: String,
    pub kind: RuleKind,
    /// `cargo test`, the whole command, the path or URL, or the input as compact JSON.
    pub value: String,
}

/// A rule of one chat: allowed there, and nowhere else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatRule {
    pub id: ChatRuleId,
    pub chat_id: ChatId,
    #[serde(flatten)]
    pub spec: RuleSpec,
    pub created_at: UnixMillis,
}

/// The command of a `Bash` input.
fn command_of(input: &Value) -> Option<&str> {
    input
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|c| !c.is_empty())
}

/// A request that asks to leave the sandbox is never covered by a rule.
fn unsandboxed(input: &Value) -> bool {
    input
        .get("dangerouslyDisableSandbox")
        .is_some_and(|v| v.as_bool().unwrap_or(true))
}

/// The words of a simple command, or none when it is anything else.
fn simple_words(command: &str) -> Option<Vec<&str>> {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_-./:=@%+,".contains(c);
    if command.is_empty() || !command.chars().all(|c| safe(c) || c == ' ') {
        return None;
    }
    let words: Vec<&str> = command.split(' ').collect();
    // Single spaces only: an empty word is a double space.
    words.iter().all(|w| !w.is_empty()).then_some(words)
}

/// A command with a destructive word anywhere in it, even inside a compound line.
fn has_destructive_word(command: &str) -> bool {
    command
        .split(|c: char| c.is_whitespace() || ";&|()<>`$'\"{}".contains(c))
        .any(|word| {
            let name = word.rsplit('/').next().unwrap_or(word);
            DESTRUCTIVE.contains(&name)
        })
}

/// The `program subcommand` family of a simple command, when it has one.
fn family_of(words: &[&str]) -> Option<String> {
    let [program, sub, ..] = words else {
        return None;
    };
    let word = sub.starts_with(|c: char| c.is_ascii_lowercase())
        && sub
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == ':');
    (SUBCOMMAND_PROGRAMS.contains(program) && word && !RISKY_SUBCOMMANDS.contains(sub))
        .then(|| format!("{program} {sub}"))
}

/// The path or URL a file or fetch tool names, when it names one cleanly.
fn target_of(tool: &str, input: &Value) -> Option<String> {
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| input.get(*key).and_then(Value::as_str))
    };
    match tool {
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "Read" => {
            let path = field(&["file_path", "notebook_path", "path"])?;
            let clean = path.starts_with('/')
                && !path.contains('\n')
                && !path.split('/').any(|part| part == "..");
            clean.then(|| path.to_owned())
        }
        "WebFetch" => {
            let url = field(&["url"])?;
            (url.starts_with("https://") && !url.contains(char::is_whitespace))
                .then(|| url.to_owned())
        }
        _ => None,
    }
}

impl RuleSpec {
    /// The rule a request of `tool` with `input` would be allowed as, or none when no safe rule
    /// can be formed (see the module docs). `blocked_path` is the path outside the thread's
    /// folders the call needs: such a request forms no rule.
    #[must_use]
    pub fn for_request(tool: &str, input: &Value, blocked_path: Option<&str>) -> Option<Self> {
        if blocked_path.is_some() || tool.is_empty() || NEVER_ALLOWED.contains(&tool) {
            return None;
        }
        let spec = |kind, value: String| Self {
            tool: tool.to_owned(),
            kind,
            value,
        };
        if tool == "Bash" {
            if unsandboxed(input) {
                return None;
            }
            let command = command_of(input)?;
            if has_destructive_word(command) {
                return None;
            }
            if let Some(family) = simple_words(command).and_then(|words| family_of(&words)) {
                return Some(spec(RuleKind::Command, family));
            }
            let exact =
                command.chars().count() <= EXACT_COMMAND_MAX && !command.contains(['\n', '\r']);
            return exact.then(|| spec(RuleKind::ExactCommand, command.to_owned()));
        }
        if let Some(target) = target_of(tool, input) {
            return Some(spec(RuleKind::Target, target));
        }
        if matches!(
            tool,
            "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "Read" | "WebFetch"
        ) {
            // A file or fetch call without a clean target is not guessed at.
            return None;
        }
        let compact = serde_json::to_string(input).ok()?;
        (compact.chars().count() <= INPUT_MAX && !input.is_null())
            .then(|| spec(RuleKind::Input, compact))
    }

    /// Whether a request of `tool` with `input` is covered. `blocked_path` as in
    /// [`Self::for_request`]: a call that needs a path outside the thread's folders is not.
    #[must_use]
    pub fn matches(&self, tool: &str, input: &Value, blocked_path: Option<&str>) -> bool {
        if blocked_path.is_some() || tool != self.tool || NEVER_ALLOWED.contains(&tool) {
            return false;
        }
        match self.kind {
            RuleKind::Command | RuleKind::ExactCommand => {
                if unsandboxed(input) {
                    return false;
                }
                let Some(command) = command_of(input) else {
                    return false;
                };
                if self.kind == RuleKind::ExactCommand {
                    return command == self.value;
                }
                !has_destructive_word(command)
                    && simple_words(command)
                        .is_some_and(|words| family_of(&words).as_deref() == Some(&self.value))
            }
            RuleKind::Target => target_of(tool, input).as_deref() == Some(&self.value),
            RuleKind::Input => {
                serde_json::from_str::<Value>(&self.value).is_ok_and(|stored| &stored == input)
            }
        }
    }

    /// What the rule covers, in the words the card's button and the properties column show:
    /// `cargo test`, `git push origin x (this exact command)`, `Edit on /w/a.rs`.
    #[must_use]
    pub fn subject(&self) -> String {
        match self.kind {
            RuleKind::Command => self.value.clone(),
            RuleKind::ExactCommand => format!("{} (this exact command)", self.value),
            RuleKind::Target => format!("{} on {}", self.tool, self.value),
            RuleKind::Input => format!("{} with exactly {}", self.tool, self.value),
        }
    }
}

impl ChatRule {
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

    fn bash(command: &str) -> Value {
        json!({ "command": command, "description": "run it" })
    }

    fn rule_for(command: &str) -> Option<RuleSpec> {
        RuleSpec::for_request("Bash", &bash(command), None)
    }

    #[test]
    fn a_subcommand_program_is_a_family_of_the_program_and_subcommand() {
        let spec = rule_for("cargo test -p ot-chat").expect("a rule");
        assert_eq!(
            (spec.kind, spec.value.as_str()),
            (RuleKind::Command, "cargo test")
        );
        assert_eq!(spec.subject(), "cargo test");
        assert!(spec.matches("Bash", &bash("cargo test"), None));
        assert!(spec.matches("Bash", &bash("cargo test -p foo -- --nocapture"), None));
        assert!(!spec.matches("Bash", &bash("cargo publish"), None));
        assert!(!spec.matches("Bash", &bash("cargo -q test"), None));
        assert!(!spec.matches("Bash", &bash("cargo testify"), None));
        assert!(!spec.matches("Bash", &bash("/usr/bin/cargo test"), None));
        assert!(!spec.matches("Read", &bash("cargo test"), None));
    }

    #[test]
    fn a_family_never_rides_a_compound_line_or_substitution() {
        let spec = rule_for("cargo test").expect("a rule");
        for command in [
            "cargo test && echo hi",
            "cargo test; echo hi",
            "cargo test | tee out",
            "cargo test > out",
            "cargo test $(echo hi)",
            "cargo test `echo hi`",
            "cargo test \"-p foo\"",
            "cargo test *",
            "cargo test\nmake deploy",
            "cargo test  -p x",
        ] {
            assert!(!spec.matches("Bash", &bash(command), None), "{command}");
        }
    }

    #[test]
    fn a_risky_subcommand_or_unknown_program_is_the_exact_command_only() {
        let push = rule_for("git push origin main").expect("a rule");
        assert_eq!(push.kind, RuleKind::ExactCommand);
        assert!(push.matches("Bash", &bash("git push origin main"), None));
        assert!(!push.matches("Bash", &bash("git push --force origin main"), None));
        assert!(!push.matches("Bash", &bash("git push"), None));
        let ls = rule_for("ls -la src").expect("a rule");
        assert_eq!(ls.kind, RuleKind::ExactCommand);
        assert!(!ls.matches("Bash", &bash("ls -la"), None));
        let compound = rule_for("cargo fmt && cargo clippy").expect("a rule");
        assert_eq!(compound.kind, RuleKind::ExactCommand);
        assert!(compound.matches("Bash", &bash("cargo fmt && cargo clippy"), None));
        assert!(!compound.matches("Bash", &bash("cargo fmt && cargo clippy && x"), None));
        assert_eq!(
            rule_for("npm run build").expect("a rule").kind,
            RuleKind::ExactCommand
        );
        assert_eq!(
            rule_for("git -C x status").expect("a rule").kind,
            RuleKind::ExactCommand
        );
    }

    #[test]
    fn a_destructive_command_forms_no_rule() {
        for command in [
            "rm -rf target",
            "rm file",
            "sudo cargo test",
            "cargo test && rm -rf /",
            "git status; mv a b",
            "chmod +x run.sh",
            "/bin/rm x",
            "kill 1",
            "xargs cargo test",
        ] {
            assert_eq!(rule_for(command), None, "{command}");
        }
        // A word that merely contains one is not destructive.
        assert!(rule_for("cargo test farm").is_some());
    }

    #[test]
    fn a_long_multiline_or_unsandboxed_command_forms_no_rule() {
        assert_eq!(rule_for(&format!("echo {}", "a".repeat(200))), None);
        assert_eq!(rule_for("echo a\necho b"), None);
        let escape = json!({ "command": "cargo test", "dangerouslyDisableSandbox": true });
        assert_eq!(RuleSpec::for_request("Bash", &escape, None), None);
        let spec = rule_for("cargo test").expect("a rule");
        assert!(!spec.matches("Bash", &escape, None));
        assert_eq!(RuleSpec::for_request("Bash", &json!({}), None), None);
    }

    #[test]
    fn a_blocked_path_forms_no_rule_and_matches_none() {
        assert_eq!(
            RuleSpec::for_request("Bash", &bash("cargo test"), Some("/etc")),
            None
        );
        let spec = rule_for("cargo test").expect("a rule");
        assert!(!spec.matches("Bash", &bash("cargo test"), Some("/etc")));
    }

    #[test]
    fn a_file_rule_is_the_tool_and_the_exact_path() {
        let edit = json!({ "file_path": "/w/src/a.rs", "old_string": "x", "new_string": "y" });
        let spec = RuleSpec::for_request("Edit", &edit, None).expect("a rule");
        assert_eq!(
            (spec.kind, spec.value.as_str()),
            (RuleKind::Target, "/w/src/a.rs")
        );
        assert_eq!(spec.subject(), "Edit on /w/src/a.rs");
        assert!(spec.matches("Edit", &edit, None));
        assert!(spec.matches("Edit", &json!({ "file_path": "/w/src/a.rs" }), None));
        assert!(!spec.matches("Edit", &json!({ "file_path": "/w/src/b.rs" }), None));
        assert!(!spec.matches("Write", &json!({ "file_path": "/w/src/a.rs" }), None));
        assert_eq!(
            RuleSpec::for_request("Edit", &json!({ "file_path": "src/a.rs" }), None),
            None
        );
        assert_eq!(
            RuleSpec::for_request("Write", &json!({ "file_path": "/w/../etc/x" }), None),
            None
        );
        assert_eq!(RuleSpec::for_request("Edit", &json!({}), None), None);
    }

    #[test]
    fn a_fetch_rule_is_the_exact_url() {
        let fetch = json!({ "url": "https://docs.rs/serde", "prompt": "summarise" });
        let spec = RuleSpec::for_request("WebFetch", &fetch, None).expect("a rule");
        assert_eq!(spec.subject(), "WebFetch on https://docs.rs/serde");
        assert!(spec.matches("WebFetch", &fetch, None));
        assert!(!spec.matches("WebFetch", &json!({ "url": "https://docs.rs/other" }), None));
        assert_eq!(
            RuleSpec::for_request("WebFetch", &json!({ "url": "http://x" }), None),
            None
        );
    }

    #[test]
    fn another_tool_is_the_tool_and_its_exact_input() {
        let input = json!({ "a": 1, "b": "two" });
        let spec = RuleSpec::for_request("mcp__x__y", &input, None).expect("a rule");
        assert_eq!(spec.kind, RuleKind::Input);
        assert!(spec.matches("mcp__x__y", &json!({ "b": "two", "a": 1 }), None));
        assert!(!spec.matches("mcp__x__y", &json!({ "a": 1 }), None));
        assert!(!spec.matches("mcp__x__z", &input, None));
        assert_eq!(RuleSpec::for_request("mcp__x__y", &Value::Null, None), None);
        let big = json!({ "a": "x".repeat(400) });
        assert_eq!(RuleSpec::for_request("mcp__x__y", &big, None), None);
    }

    #[test]
    fn a_plan_or_question_tool_is_never_allowed_ahead() {
        for tool in ["ExitPlanMode", "AskUserQuestion", "EnterPlanMode"] {
            assert_eq!(RuleSpec::for_request(tool, &json!({ "a": 1 }), None), None);
        }
    }

    #[test]
    fn a_kind_round_trips_through_its_column() {
        for kind in [
            RuleKind::Command,
            RuleKind::ExactCommand,
            RuleKind::Target,
            RuleKind::Input,
        ] {
            assert_eq!(RuleKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(RuleKind::parse("other"), None);
    }
}
