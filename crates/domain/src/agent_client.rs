//! Outside-agent clients: Claude Code, Codex and other MCP clients the user connected to otd, each
//! with its own token and access tier (OT plan 01a23a7f, extending ADR-10's per-holder tokens).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{AgentClientId, UnixMillis};

/// A client's sign-in lapses after this long without use: 30 days.
pub const AGENT_CLIENT_IDLE_EXPIRY_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// The longest client name otd accepts.
pub const AGENT_CLIENT_NAME_MAX: usize = 64;

/// What an outside agent may do. Each tier includes everything in the one before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentTier {
    /// Read plans, tasks, chats, notes, projects and runs; change nothing.
    ReadOnly,
    /// Read, plus create and update plans, tasks and notes, record runs, and start or message
    /// chats.
    Launch,
    /// Everything an agent may do: launch, plus automations and deletes.
    Full,
}

/// Text that is not the string form of an [`AgentTier`] or [`AgentClientKind`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown value {0:?}")]
pub struct AgentClientParseError(pub String);

impl AgentTier {
    /// Every tier, narrowest first.
    pub const ALL: [Self; 3] = [Self::ReadOnly, Self::Launch, Self::Full];

    /// The stored and wire form: `readOnly`, `launch` or `full`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "readOnly",
            Self::Launch => "launch",
            Self::Full => "full",
        }
    }

    /// The name a person reads.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read only",
            Self::Launch => "Read and launch",
            Self::Full => "Full access",
        }
    }
}

impl fmt::Display for AgentTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AgentTier {
    type Err = AgentClientParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|tier| tier.as_str() == s)
            .ok_or_else(|| AgentClientParseError(s.to_owned()))
    }
}

/// Which outside agent a client is, so the apps can show setup steps and an icon for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentClientKind {
    /// Claude Code, spawning `ot-mcp` over stdio.
    ClaudeCode,
    /// Codex, spawning `ot-mcp` over stdio.
    Codex,
    /// A client that signed in over ot-mcp's HTTP transport (OAuth).
    Http,
    /// Anything else that spawns `ot-mcp`.
    Other,
}

impl AgentClientKind {
    /// Every kind, in a stable order.
    pub const ALL: [Self; 4] = [Self::ClaudeCode, Self::Codex, Self::Http, Self::Other];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claudeCode",
            Self::Codex => "codex",
            Self::Http => "http",
            Self::Other => "other",
        }
    }
}

impl fmt::Display for AgentClientKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AgentClientKind {
    type Err = AgentClientParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| AgentClientParseError(s.to_owned()))
    }
}

/// An outside agent connected to otd. Its token is never part of this type: otd keeps only a hash
/// and hands the token out once, when it is issued or renewed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentClient {
    pub id: AgentClientId,
    /// What the user called it, e.g. "Claude Code".
    pub name: String,
    pub kind: AgentClientKind,
    pub tier: AgentTier,
    pub created_at: UnixMillis,
    /// When its current token was issued (at creation, or the last renewal).
    pub issued_at: UnixMillis,
    /// The last time it authenticated; `None` if it never has with its current token.
    pub last_used_at: Option<UnixMillis>,
    /// When its token stops working unless used first: 30 days after the later of `issued_at` and
    /// `last_used_at`.
    pub expires_at: UnixMillis,
}

impl AgentClient {
    /// When a token issued at `issued_at` and last used at `last_used_at` lapses.
    #[must_use]
    pub fn expiry(issued_at: UnixMillis, last_used_at: Option<UnixMillis>) -> UnixMillis {
        last_used_at
            .map_or(issued_at, |used| used.max(issued_at))
            .plus_millis(AGENT_CLIENT_IDLE_EXPIRY_MS)
    }

    /// Whether its token has lapsed at `now`.
    #[must_use]
    pub fn is_expired(&self, now: UnixMillis) -> bool {
        now >= self.expires_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers_round_trip_and_order_narrowest_first() {
        for tier in AgentTier::ALL {
            assert_eq!(tier.as_str().parse::<AgentTier>().ok(), Some(tier));
            assert_eq!(
                serde_json::to_value(tier).ok(),
                Some(serde_json::Value::String(tier.as_str().to_owned()))
            );
        }
        assert!(AgentTier::ReadOnly < AgentTier::Launch && AgentTier::Launch < AgentTier::Full);
        assert!("admin".parse::<AgentTier>().is_err());
    }

    #[test]
    fn kinds_round_trip() {
        for kind in AgentClientKind::ALL {
            assert_eq!(kind.as_str().parse::<AgentClientKind>().ok(), Some(kind));
            assert_eq!(
                serde_json::to_value(kind).ok(),
                Some(serde_json::Value::String(kind.as_str().to_owned()))
            );
        }
    }

    #[test]
    fn expiry_runs_thirty_days_from_the_last_use_or_issue() {
        let issued = UnixMillis(1_000);
        assert_eq!(
            AgentClient::expiry(issued, None),
            UnixMillis(1_000 + AGENT_CLIENT_IDLE_EXPIRY_MS)
        );
        let used = UnixMillis(5_000);
        assert_eq!(
            AgentClient::expiry(issued, Some(used)),
            UnixMillis(5_000 + AGENT_CLIENT_IDLE_EXPIRY_MS)
        );
        // A use recorded before a renewal does not shorten the renewed token's life.
        assert_eq!(
            AgentClient::expiry(used, Some(issued)),
            UnixMillis(5_000 + AGENT_CLIENT_IDLE_EXPIRY_MS)
        );
    }
}
