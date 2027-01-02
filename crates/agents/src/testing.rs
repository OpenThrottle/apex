//! Checks every driver's tests run against its decoder: the [`Decoder`] contract, proved per CLI.

use std::path::PathBuf;

use crate::{AgentEvent, Decoder, Outcome, UsageLimit};

/// Decode `lines` and return the usage limit the run ended on.
///
/// # Panics
///
/// When the lines do not end the run as exactly one `Finished { outcome: UsageLimited(..) }`.
pub fn assert_usage_limited(decoder: &mut dyn Decoder, lines: &[&str]) -> UsageLimit {
    let events: Vec<AgentEvent> = lines.iter().flat_map(|line| decoder.decode(line)).collect();
    let mut finished = events.iter().filter_map(|event| match event {
        AgentEvent::Finished { outcome, .. } => Some(outcome),
        _ => None,
    });
    match (finished.next(), finished.next()) {
        (Some(Outcome::UsageLimited(limit)), None) => limit.clone(),
        _ => panic!("expected one Finished with a UsageLimited outcome, got {events:?}"),
    }
}

/// Decode `lines` and return the message of the context overflow the run ended on.
///
/// # Panics
///
/// When the lines do not end the run as exactly one `Finished { outcome: ContextOverflow { .. } }`.
pub fn assert_context_overflow(decoder: &mut dyn Decoder, lines: &[&str]) -> String {
    match finished_outcome(decoder, lines) {
        Outcome::ContextOverflow { message } => message,
        other => panic!("expected a ContextOverflow outcome, got {other:?}"),
    }
}

/// Decode `lines`, which end the run in an error that is not a full context window (a usage limit,
/// a network error), and return how it ended.
///
/// # Panics
///
/// When the lines do not end the run as exactly one `Finished`, or end it as a `ContextOverflow`
/// or a `Success`.
pub fn assert_not_context_overflow(decoder: &mut dyn Decoder, lines: &[&str]) -> Outcome {
    match finished_outcome(decoder, lines) {
        outcome @ (Outcome::Error { .. } | Outcome::UsageLimited(_)) => outcome,
        other => panic!("expected an error that is not an overflow, got {other:?}"),
    }
}

fn finished_outcome(decoder: &mut dyn Decoder, lines: &[&str]) -> Outcome {
    let events: Vec<AgentEvent> = lines.iter().flat_map(|line| decoder.decode(line)).collect();
    let mut finished = events.iter().filter_map(|event| match event {
        AgentEvent::Finished { outcome, .. } => Some(outcome),
        _ => None,
    });
    match (finished.next(), finished.next()) {
        (Some(outcome), None) => outcome.clone(),
        _ => panic!("expected exactly one Finished, got {events:?}"),
    }
}

/// A made-up folder to run in, absolute on this system.
#[must_use]
pub fn work_dir() -> PathBuf {
    PathBuf::from(if cfg!(windows) { "C:/work" } else { "/work" })
}

/// A stand-in for 1Password's `op`, for tests of anything that reads a secret: a shell script in a
/// folder of its own, so the real one is never run.
#[cfg(unix)]
#[derive(Debug)]
pub struct FakeOp {
    dir: tempfile::TempDir,
}

#[cfg(unix)]
impl FakeOp {
    /// What it answers to `--version`.
    pub const VERSION: &str = "2.30.3";

    /// An `op` that runs the shell lines `body`, after noting its arguments and environment.
    ///
    /// # Errors
    /// When the script cannot be written.
    pub fn new(body: &str) -> std::io::Result<Self> {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir()?;
        let op = dir.path().join("op");
        let calls = dir.path().join("calls");
        let env = dir.path().join("env");
        std::fs::write(
            &op,
            format!(
                "#!/bin/sh\n(IFS='|'; echo \"$#|$*\") >> '{}'\n\
                 [ \"$1\" = --version ] && {{ echo {}; exit; }}\n\
                 /usr/bin/env > '{}'\n{body}\n",
                calls.display(),
                Self::VERSION,
                env.display()
            ),
        )?;
        std::fs::set_permissions(&op, std::fs::Permissions::from_mode(0o755))?;
        Ok(Self { dir })
    }

    /// An `op` that prints `value` (which holds no single quote) for every reference.
    ///
    /// # Errors
    /// As [`Self::new`].
    pub fn printing(value: &str) -> std::io::Result<Self> {
        Self::new(&format!("printf %s '{value}'"))
    }

    /// How it is run, in an environment that holds nothing of this process's.
    #[must_use]
    pub fn cli(&self) -> crate::secrets::OpCli {
        crate::secrets::OpCli::on_path(self.dir.path())
            .with_env(&[("HOME", "/home/me"), ("PATH", "/usr/bin:/bin")])
    }

    /// A memory store that reads references with this `op`.
    #[must_use]
    pub fn store(&self) -> std::sync::Arc<dyn crate::SecretStore> {
        let inner = std::sync::Arc::new(crate::secrets::MemorySecretStore::new());
        crate::secrets::open_store(Some(inner), self.dir.path(), self.cli())
    }

    /// Its folder, where [`Self::store`] keeps its references.
    #[must_use]
    pub fn dir(&self) -> &std::path::Path {
        self.dir.path()
    }

    /// The environment of the last run that was not for its version, sorted `NAME=value` lines.
    #[must_use]
    pub fn env(&self) -> Vec<String> {
        let mut lines: Vec<String> = std::fs::read_to_string(self.dir.path().join("env"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        lines.sort();
        lines
    }

    /// Each run's argument count and arguments, joined with `|`.
    #[must_use]
    pub fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}
