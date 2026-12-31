//! Connection diagnostics by stage (plan 01a2a1cb, R8): every attempt to reach a daemon is
//! recorded as the stages it went through, each with its duration and, for the one that failed,
//! why. The app turns the first failing stage of the best attempt into one plain sentence, and
//! "Copy Diagnostics" lists every attempt. Nothing here holds the device token.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use crate::{Client, ConnectError, OtApiClient as _};

/// The marker the pinned verifier puts in its error, so a changed certificate is told apart from
/// any other TLS failure.
pub(crate) const FINGERPRINT_MISMATCH: &str = "does not match the pinned fingerprint";

/// A step of reaching a daemon, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The host name becomes addresses.
    Resolve,
    /// The TCP (or socket) connection opens.
    Connect,
    /// A relay route: the relay itself answers (its name, TCP, its certificate, the WebSocket).
    Relay,
    /// A relay route: the Mac is connected to the relay, so the relay has someone to splice to.
    RelayPeer,
    /// The TLS handshake, which checks the pinned certificate.
    Tls,
    /// The daemon accepts the device token.
    Auth,
    /// The daemon answers `system.info` the way this app expects.
    ApiVersion,
    /// The first subscription is up.
    Subscription,
}

impl Stage {
    /// The stage's name, as the diagnostics list it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Resolve => "Resolve",
            Self::Connect => "Connect",
            Self::Relay => "Relay",
            Self::RelayPeer => "Mac at relay",
            Self::Tls => "TLS",
            Self::Auth => "Auth",
            Self::ApiVersion => "API version",
            Self::Subscription => "First subscription",
        }
    }
}

/// Why a stage failed, as a kind the banner words once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// Nothing answered: the port is closed, the host is down or there is no route.
    Unreachable,
    /// Something was reached, but it did not answer in time.
    TimedOut,
    /// The name did not resolve.
    NameNotFound,
    /// Another certificate than the pinned one.
    CertificateChanged,
    /// The TLS handshake failed for another reason.
    TlsFailed,
    /// The daemon refused the token (401 or 403): the device was removed.
    Revoked,
    /// The daemon refused the connection for another reason.
    Rejected,
    /// The daemon does not speak the API this app does: it is too old or too new.
    VersionMismatch,
    /// Anything else.
    Other,
}

/// What went wrong at a stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageFailure {
    pub cause: Cause,
    pub message: String,
}

/// One stage of one attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageRecord {
    pub stage: Stage,
    pub duration_ms: u64,
    pub failure: Option<StageFailure>,
    /// Something worth knowing about a stage that passed ("otd 0.5.2").
    pub note: Option<String>,
}

/// One try at one address, with the stages it went through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub address: String,
    pub stages: Vec<StageRecord>,
}

impl Attempt {
    #[must_use]
    pub fn new(address: impl Into<String>) -> Self {
        Self {
            address: address.into(),
            stages: Vec::new(),
        }
    }

    /// A stage that passed.
    pub fn passed(&mut self, stage: Stage, took: Duration) {
        self.stages.push(StageRecord {
            stage,
            duration_ms: millis(took),
            failure: None,
            note: None,
        });
    }

    /// A stage that passed, with a note.
    pub fn passed_with(&mut self, stage: Stage, took: Duration, note: String) {
        self.stages.push(StageRecord {
            stage,
            duration_ms: millis(took),
            failure: None,
            note: Some(note),
        });
    }

    /// A stage that failed.
    pub fn failed(
        &mut self,
        stage: Stage,
        took: Duration,
        cause: Cause,
        message: impl Into<String>,
    ) {
        self.stages.push(StageRecord {
            stage,
            duration_ms: millis(took),
            failure: Some(StageFailure {
                cause,
                message: message.into(),
            }),
            note: None,
        });
    }

    /// The first stage that failed.
    #[must_use]
    pub fn failure(&self) -> Option<(&StageRecord, &StageFailure)> {
        self.stages
            .iter()
            .find_map(|record| record.failure.as_ref().map(|failure| (record, failure)))
    }

    /// Every stage passed.
    #[must_use]
    pub fn succeeded(&self) -> bool {
        self.failure().is_none() && !self.stages.is_empty()
    }

    /// How many stages passed before the first failure: how far this attempt got.
    #[must_use]
    pub fn progress(&self) -> usize {
        self.stages
            .iter()
            .take_while(|record| record.failure.is_none())
            .count()
    }

    /// Replace `secret` wherever it appears in an error message. The messages never carry the
    /// token, so this is the second line of defence, not the first.
    #[must_use]
    pub fn redacted(mut self, secret: &str) -> Self {
        if secret.is_empty() {
            return self;
        }
        for record in &mut self.stages {
            if let Some(failure) = &mut record.failure {
                failure.message = failure.message.replace(secret, "<redacted>");
            }
            if let Some(note) = &mut record.note {
                *note = note.replace(secret, "<redacted>");
            }
        }
        self
    }

    /// The attempt as lines of text: its address, then a line per stage.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![self.address.clone()];
        for record in &self.stages {
            let mut line = format!(
                "  {}: {} in {} ms",
                record.stage.label(),
                if record.failure.is_some() {
                    "failed"
                } else {
                    "ok"
                },
                record.duration_ms
            );
            if let Some(note) = &record.note {
                let _ = write!(line, " ({note})");
            }
            if let Some(failure) = &record.failure {
                let _ = write!(line, ": {}", failure.message);
            }
            lines.push(line);
        }
        if self.stages.is_empty() {
            lines.push("  not tried".to_owned());
        }
        lines
    }
}

/// The attempt that got furthest; the first of equals, since addresses come best route first.
#[must_use]
pub fn best(attempts: &[Attempt]) -> Option<&Attempt> {
    let mut best: Option<&Attempt> = None;
    for attempt in attempts {
        if best.is_none_or(|b| attempt.progress() > b.progress()) {
            best = Some(attempt);
        }
    }
    best
}

fn millis(took: Duration) -> u64 {
    u64::try_from(took.as_millis()).unwrap_or(u64::MAX)
}

/// Classify a failed TCP or socket connect.
pub(crate) fn connect_cause(err: &std::io::Error) -> Cause {
    if err.kind() == std::io::ErrorKind::TimedOut {
        Cause::TimedOut
    } else {
        Cause::Unreachable
    }
}

/// Classify a failed WebSocket upgrade, which is where the token is checked.
pub(crate) fn auth_cause(err: &ConnectError) -> Cause {
    if err.is_unauthorized() {
        Cause::Revoked
    } else {
        Cause::Rejected
    }
}

/// Ask the daemon for `system.info` to see that it speaks this app's API, and record the stage on
/// `attempt`. A daemon without the method is too old; one that answers in another shape, too new.
///
/// # Errors
/// What the call failed with.
pub async fn check_api(client: &Client, attempt: &mut Attempt) -> Result<(), String> {
    let started = Instant::now();
    let answer = tokio::time::timeout(crate::CONNECT_TIMEOUT, client.system_info()).await;
    let took = started.elapsed();
    let (cause, message) = match answer {
        Ok(Ok(info)) => {
            attempt.passed_with(Stage::ApiVersion, took, format!("otd {}", info.version));
            return Ok(());
        }
        Ok(Err(jsonrpsee::core::ClientError::Call(err))) if err.code() == -32601 => (
            Cause::VersionMismatch,
            "the daemon does not know a call this app makes: it is too old".to_owned(),
        ),
        Ok(Err(jsonrpsee::core::ClientError::ParseError(err))) => (
            Cause::VersionMismatch,
            format!("the daemon answered in a shape this app does not know: {err}"),
        ),
        Ok(Err(err)) => (Cause::Other, err.to_string()),
        Err(_) => (Cause::TimedOut, "the daemon did not answer".to_owned()),
    };
    attempt.failed(Stage::ApiVersion, took, cause, message.clone());
    Err(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reached_revoked() -> Attempt {
        let mut attempt = Attempt::new("10.0.0.2:7420");
        attempt.passed(Stage::Resolve, Duration::from_millis(1));
        attempt.passed(Stage::Connect, Duration::from_millis(3));
        attempt.passed(Stage::Tls, Duration::from_millis(5));
        attempt.failed(
            Stage::Auth,
            Duration::from_millis(2),
            Cause::Revoked,
            "rejected with 401 for token t.secret",
        );
        attempt
    }

    #[test]
    fn a_call_the_daemon_does_not_know_says_what_to_update() {
        use jsonrpsee::types::ErrorObjectOwned;
        let unknown = ErrorObjectOwned::owned(-32601, "Method not found", None::<()>);
        let said = crate::refusal_text(&unknown);
        assert!(said.contains("needs an update"), "{said}");
        let other = ErrorObjectOwned::owned(-32004, "automation not found", None::<()>);
        assert_eq!(crate::refusal_text(&other), "automation not found");
    }

    #[test]
    fn the_best_attempt_is_the_one_that_got_furthest() {
        let mut refused = Attempt::new("10.0.0.1:7420");
        refused.passed(Stage::Resolve, Duration::ZERO);
        refused.failed(
            Stage::Connect,
            Duration::ZERO,
            Cause::Unreachable,
            "refused",
        );
        let attempts = [refused, reached_revoked()];
        let best = best(&attempts).expect("one");
        assert_eq!(best.address, "10.0.0.2:7420");
        assert_eq!(best.failure().map(|(r, _)| r.stage), Some(Stage::Auth));
    }

    #[test]
    fn redaction_removes_the_secret_from_every_line() {
        let text = reached_revoked().redacted("t.secret").lines().join("\n");
        assert!(!text.contains("t.secret"), "{text}");
        assert!(text.contains("Auth: failed"), "{text}");
    }
}
