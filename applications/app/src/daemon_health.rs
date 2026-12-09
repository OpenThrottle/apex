//! What the status item says about the daemon: the login item's registration (`daemon_agent`,
//! packaged macOS app only) combined with app-core's connection. A port of the frozen SwiftUI app's
//! `DaemonHealth` and `DaemonRegistration` (`DaemonService.swift`). Pure, so it is tested here.

use ot_ui::{ConnectionStatus, DaemonLifecycle};

/// The login item, as SMAppService reports it, or the reason registering it failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Registration {
    NotRegistered,
    Enabled,
    RequiresApproval,
    NotFound,
    Failed(String),
}

/// What the agent publishes: the login item, and what it is doing about the daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentState {
    pub(crate) registration: Registration,
    /// `None` before the first step.
    pub(crate) lifecycle: Option<DaemonLifecycle>,
}

/// What the bundled `ot doctor` says about Claude Code (`claude_code`, packaged macOS app only).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ClaudeCode {
    /// Not looked up (no bundled `ot`, or the daemon has not been online yet), or the report could
    /// not be read.
    #[default]
    Unknown,
    Found,
    /// `source` is the daemon's PATH source (`login_shell`, `last_good`, `static`, `inherited`).
    Missing {
        source: Option<String>,
    },
}

/// The health line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Health {
    Connected,
    Connecting,
    /// The daemon has not answered yet and is expected to: the banner's "Starting…".
    Starting,
    Offline,
    NeedsApproval,
    /// A packaged app whose login item SMAppService cannot find.
    NotInstalled,
}

impl Health {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Connected => "Daemon running",
            Self::Connecting => "Connecting to daemon…",
            Self::Starting => "Starting OpenThrottle…",
            Self::Offline => "Daemon offline",
            Self::NeedsApproval => "Approve OpenThrottle in Login Items",
            Self::NotInstalled => "Daemon not installed",
        }
    }

    /// Approval and install state win over the connection. The connection is app-core's, the one
    /// the banner draws, so the status item and the banner never tell different stories. With no
    /// agent (`cargo run`, `dx serve`) it is the connection alone.
    pub(crate) const fn resolve(
        registration: Option<&Registration>,
        connection: ConnectionStatus,
    ) -> Self {
        match registration {
            Some(Registration::RequiresApproval) => Self::NeedsApproval,
            Some(Registration::NotFound) => Self::NotInstalled,
            _ => match connection {
                ConnectionStatus::Online => Self::Connected,
                ConnectionStatus::Offline => Self::Offline,
                ConnectionStatus::Starting => Self::Starting,
                ConnectionStatus::Connecting => Self::Connecting,
            },
        }
    }
}

/// The line under the health line: why registering failed, when it did.
pub(crate) fn registration_error(registration: Option<&Registration>) -> Option<&str> {
    match registration {
        Some(Registration::Failed(reason)) => Some(reason),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_and_install_win_over_the_connection() {
        for status in [ConnectionStatus::Online, ConnectionStatus::Offline] {
            assert_eq!(
                Health::resolve(Some(&Registration::RequiresApproval), status),
                Health::NeedsApproval
            );
            assert_eq!(
                Health::resolve(Some(&Registration::NotFound), status),
                Health::NotInstalled
            );
        }
    }

    #[test]
    fn otherwise_the_connection_decides() {
        let failed = Registration::Failed("denied".to_owned());
        for registration in [
            None,
            Some(&Registration::Enabled),
            Some(&Registration::NotRegistered),
            Some(&failed),
        ] {
            assert_eq!(
                Health::resolve(registration, ConnectionStatus::Online),
                Health::Connected
            );
            assert_eq!(
                Health::resolve(registration, ConnectionStatus::Offline),
                Health::Offline
            );
            assert_eq!(
                Health::resolve(registration, ConnectionStatus::Starting),
                Health::Starting
            );
            assert_eq!(
                Health::resolve(registration, ConnectionStatus::Connecting),
                Health::Connecting
            );
        }
    }

    #[test]
    fn only_a_failed_registration_has_an_error_line() {
        let failed = Registration::Failed("Operation not permitted".to_owned());
        assert_eq!(
            registration_error(Some(&failed)),
            Some("Operation not permitted")
        );
        assert_eq!(registration_error(Some(&Registration::Enabled)), None);
        assert_eq!(registration_error(None), None);
    }
}
