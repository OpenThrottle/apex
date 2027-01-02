//! The guard for unattended runs (plan 01a28f12, decisions D1, D2 and D4): one rule set and one
//! matcher that refuse a tool call reading a known secret or doing destructive work outside the
//! run's worktree, on every driver.
//!
//! [`judge`] takes a tool call as the agent made it (tool name and JSON input) and the run's
//! [`Context`], and returns [`Verdict::Allow`] or a [`Refusal`] whose [`Refusal::message`] is what
//! the model is told. It knows nothing about any driver: each driver's form of the rules (a hook,
//! answering its permission requests, a sandbox) lives with the drivers in `ot-agents` and calls
//! this, described per rule as a [`GuardForm`].
//!
//! This is a guardrail against plain mistakes and plainly injected calls, not a security
//! boundary. A word only known at run time (`$VAR` other than `$HOME`, `$(…)`, a backtick) is
//! never matched, text inside quotes is an argument and never a command, shell redirections are
//! not judged as writes, and a program that opens a file itself (`python -c 'open(…)'`) is not
//! seen at all.

mod hook;
mod paths;
mod powershell;
mod rules;
mod shell;
mod tools;

use std::path::{Path, PathBuf};

pub use hook::{call_summary, hook_call, hook_verdict, refused_rule};
pub use rules::{SECRET_PATHS, SecretPath};

/// The command every hook form runs (ADR-05: hooks are `ot` subcommands).
pub const HOOK_COMMAND: &str = "ot hook pre-tool-use";

/// The variable a guarded run's agent gets with its [`Context`] as JSON, which the hook form
/// ([`HOOK_COMMAND`]) judges every call against. Without it the hook allows everything: the
/// call is not part of a guarded run.
pub const CONTEXT_ENV: &str = "OT_GUARD_CONTEXT";

/// How every refusal's [`Refusal::message`] starts, so a tool error is known as the guard's on
/// any driver ([`refused_rule`]).
pub const REFUSAL_PREFIX: &str = "OpenThrottle refused this: ";

/// One rule of the guard. [`Rule::ALL`] lists them in the order the start notice uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Rule {
    /// A `.env` or `.env.<x>` file, other than an example or template.
    EnvFile,
    /// A private file under `~/.ssh`.
    Ssh,
    /// A cloud or tool credential file (`~/.aws/`, `~/.netrc`, `~/.npmrc`, …).
    Credentials,
    /// A keychain secret printed by `security`, or a file under `~/Library/Keychains/`.
    Keychain,
    /// OpenThrottle's own secret files (TLS keys, phone access, the signing password).
    OpenThrottle,
    /// A recursive `rm` of `/`, the home folder, a direct child of either, a checkout of the
    /// repository or OT's data folder.
    RmRoot,
    /// A `git push` that rewrites or deletes a remote branch.
    GitForcePush,
    /// A command run as another user (`sudo`, `doas`).
    Sudo,
    /// A file tool's write outside the worktree, its extra folders, temp folders and the
    /// screenshot folder.
    WriteOutside,
}

impl Rule {
    /// Every rule.
    pub const ALL: [Self; 9] = [
        Self::EnvFile,
        Self::Ssh,
        Self::Credentials,
        Self::Keychain,
        Self::OpenThrottle,
        Self::RmRoot,
        Self::GitForcePush,
        Self::Sudo,
        Self::WriteOutside,
    ];

    /// Its stable id, as plan output and the notice print it.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::EnvFile => "secret.env-file",
            Self::Ssh => "secret.ssh",
            Self::Credentials => "secret.credentials",
            Self::Keychain => "secret.keychain",
            Self::OpenThrottle => "secret.openthrottle",
            Self::RmRoot => "destructive.rm-root",
            Self::GitForcePush => "destructive.git-force-push",
            Self::Sudo => "destructive.sudo",
            Self::WriteOutside => "destructive.write-outside",
        }
    }

    /// The rule whose [`Self::id`] is `id`.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|rule| rule.id() == id)
    }
}

impl std::fmt::Display for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.id())
    }
}

/// How one driver enforces one [`Rule`], as `ot-agents`' allowed-command forms do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardForm {
    /// OT's own matcher ([`judge`]) decides every call the rule is about.
    Exact,
    /// The driver's own mechanism decides and differs from the matcher, broader or narrower;
    /// `effective` says how, for the run's start notice.
    Widened { effective: String },
    /// Nothing refuses it on this driver.
    Unsupported,
}

/// The run a tool call belongs to. Every path is resolved (`..` and symbolic links) before it is
/// compared, so it may be given in any form.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    /// The folder the call runs in; a relative path is resolved against it.
    pub cwd: PathBuf,
    /// The run's worktree.
    pub worktree: PathBuf,
    /// Folders the run may also write (a plan's extra folders).
    pub extra_folders: Vec<PathBuf>,
    /// Where the run saves screenshots (`OT_SCREENSHOT_DIR`).
    pub screenshot_dir: Option<PathBuf>,
    /// The user's home folder, for `~` and the home-relative rules.
    pub home: PathBuf,
    /// Temp folders: never a secret, always writable ([`default_temp_dirs`]).
    pub temp_dirs: Vec<PathBuf>,
    /// The repository's other checkouts: its primary checkout and its other worktrees.
    pub checkouts: Vec<PathBuf>,
}

impl Context {
    /// A run in `worktree` (also its cwd) for the user whose home is `home`, with the
    /// [`default_temp_dirs`] and nothing else.
    #[must_use]
    pub fn new(worktree: impl Into<PathBuf>, home: impl Into<PathBuf>) -> Self {
        let worktree = worktree.into();
        Self {
            cwd: worktree.clone(),
            worktree,
            extra_folders: Vec::new(),
            screenshot_dir: None,
            home: home.into(),
            temp_dirs: default_temp_dirs(),
            checkouts: Vec::new(),
        }
    }

    /// OT's data folder, `~/.openthrottle/apex`.
    #[must_use]
    pub fn openthrottle_data(&self) -> PathBuf {
        self.home.join(".openthrottle").join("apex")
    }
}

/// `/tmp`, `/private/tmp`, `/var/folders` and `$TMPDIR` (on Windows the user's temp folder): where live tests build fake homes.
#[must_use]
pub fn default_temp_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = ["/tmp", "/private/tmp", "/var/folders"]
        .into_iter()
        .map(PathBuf::from)
        .collect();
    if cfg!(windows) {
        dirs = vec![std::env::temp_dir()];
    }
    if let Some(tmp) = std::env::var_os("TMPDIR").filter(|tmp| !tmp.is_empty()) {
        dirs.push(PathBuf::from(tmp));
    }
    dirs
}

/// What the guard says about one tool call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Refuse(Refusal),
}

/// A refused tool call: the rule it broke and why, in words about this call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub rule: Rule,
    pub reason: String,
}

impl Refusal {
    /// What the model is told, as the tool's error (plan 01a28f12, D4).
    #[must_use]
    pub fn message(&self) -> String {
        format!(
            "{REFUSAL_PREFIX}{}: {}. This run is unattended; do the task another way, or say in \
             your summary what you needed.",
            self.rule, self.reason
        )
    }
}

/// Judge one tool call: `tool` is its name as the agent wrote it (`Bash`, `shell`, `Read`,
/// `apply_patch`, …) and `input` its arguments. A shell command is judged by its simple commands
/// and their words; a file tool by the paths it names. The first rule a call breaks, in
/// [`Rule::ALL`] order per command, refuses it.
#[must_use]
pub fn judge(tool: &str, input: &serde_json::Value, context: &Context) -> Verdict {
    let call = tools::read_call(tool, input);
    let roots = rules::Roots::new(context, call.cwd.as_deref());
    let refusal = match call.kind {
        tools::Kind::Shell(commands) => commands
            .iter()
            .find_map(|command| rules::judge_shell(command, &roots)),
        tools::Kind::Files { paths, write } => paths
            .iter()
            .find_map(|path| rules::judge_file(path, write, &roots)),
    };
    refusal.map_or(Verdict::Allow, Verdict::Refuse)
}

/// [`judge`] for a shell command line, as a hook that only sees the command gets it.
#[must_use]
pub fn judge_command(command: &str, context: &Context) -> Verdict {
    judge("shell", &serde_json::json!({ "command": command }), context)
}

/// `path` as the guard compares it: made absolute against `cwd`, `..` and symbolic links
/// resolved. Exposed so a driver's form resolves its own paths the same way.
#[must_use]
pub fn resolve_path(path: &Path, cwd: &Path) -> PathBuf {
    paths::resolve(path, cwd)
}

#[cfg(test)]
mod tests;
