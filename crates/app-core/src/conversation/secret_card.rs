//! The card of a secret the agent asks for, and the line it leaves (plan 01a2c5bb). The card names
//! the secret, gives the agent's reason as the agent's words, and says where the value goes. What the
//! user types is the UI field's alone: it passes through as one intent and is in none of these types.

use ot_client::domain::{ChatSecretFile, McpField, SecretAsk, SecretDestination, SecretOutcome};

use super::{TurnItemView, waiting_label};
use crate::client::{ClientFailure, FailureKind};
use crate::secrets_settings::CredentialCheckView;
use crate::thread_chrome::short_duration;

/// What the card says while the daemon is away.
pub(super) const SECRET_OFFLINE: &str =
    "Not connected to OpenThrottle. Nothing is sent, and what you type is not kept for later.";

/// Younger than this, a file missing from the session is one the session has not told of yet.
const SETTLING_MS: i64 = 5_000;

/// How a secret request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretCardOutcome {
    Saved,
    Declined,
    /// The turn ended before anybody answered.
    Expired,
}

/// A secret request's card, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SecretCardView {
    /// "The agent asks for a secret".
    pub title: String,
    /// `STRIPE_KEY`.
    pub name: String,
    /// "The agent says".
    pub reason_label: String,
    /// The agent's own words: plain text, never Markdown.
    pub reason: String,
    /// Where the value goes, in one sentence.
    pub destination: String,
    /// What keeping it out of the chat does not do, in one sentence.
    pub limit: String,
    pub waiting_label: String,
    pub field_label: String,
    pub placeholder: String,
    pub save_label: String,
    pub decline_label: String,
    pub key_hint: String,
    /// Why the last answer was not taken, or that nothing can be sent now.
    pub problem: Option<String>,
    /// How the references typed so far were checked. Filled in by the app.
    pub checks: Vec<CredentialCheckView>,
    /// A 1Password reference can be checked from here: not on a paired device.
    pub can_check: bool,
    /// A reference 1Password could not be asked about can be saved all the same: its MCP server
    /// reads it later. One for a file is read when it is saved.
    pub can_save_unchecked: bool,
}

fn destination(ask: &SecretAsk) -> String {
    match &ask.destination {
        SecretDestination::File => "Goes to a private file this thread's commands can read for \
             24 hours, or until the thread is archived."
            .to_owned(),
        SecretDestination::McpServer { server, field, .. } => {
            let field = match field {
                McpField::Env(name) => format!("variable {name}"),
                McpField::Header(name) => format!("header {name}"),
            };
            format!(
                "Goes to the {field} of the MCP server {server}, replacing what is saved there."
            )
        }
    }
}

fn limit(ask: &SecretAsk) -> &'static str {
    match ask.destination {
        SecretDestination::File => {
            "It stays out of the chat, but the agent can read the file, and what it reads goes to \
             its model provider."
        }
        SecretDestination::McpServer { .. } => {
            "The agent is told only that it was saved, never the value."
        }
    }
}

pub(super) fn secret_card(
    ask: &SecretAsk,
    waited_ms: Option<i64>,
    problem: Option<&str>,
) -> SecretCardView {
    SecretCardView {
        title: "The agent asks for a secret".to_owned(),
        name: ask.name.clone(),
        reason_label: "The agent says".to_owned(),
        reason: ask.reason.clone(),
        destination: destination(ask),
        limit: limit(ask).to_owned(),
        waiting_label: waited_ms.map(waiting_label).unwrap_or_default(),
        field_label: format!("Value of {}", ask.name),
        placeholder: "Paste the value".to_owned(),
        save_label: "Save securely".to_owned(),
        decline_label: "Decline".to_owned(),
        key_hint: "\u{21a9} to type, then \u{21a9} to save \u{b7} Esc declines".to_owned(),
        problem: problem.map(str::to_owned),
        checks: Vec::new(),
        can_check: false,
        can_save_unchecked: matches!(ask.destination, SecretDestination::McpServer { .. }),
    }
}

/// The line of a request that ended `age_ms` after it was made at the earliest. `files` are the
/// thread's live files, when the session has told of them.
pub(super) fn resolved_secret(
    id: String,
    ask: &SecretAsk,
    outcome: &SecretOutcome,
    files: Option<&[ChatSecretFile]>,
    age_ms: i64,
    online: bool,
) -> TurnItemView {
    let name = &ask.name;
    let (line, outcome, file) = match outcome {
        SecretOutcome::Saved { file_id } => (
            match &ask.destination {
                SecretDestination::File => format!("Saved {name} for this thread"),
                SecretDestination::McpServer { server, .. } => format!("Saved {name} in {server}"),
            },
            SecretCardOutcome::Saved,
            *file_id,
        ),
        SecretOutcome::Declined { .. } => (
            format!("Declined: {name}"),
            SecretCardOutcome::Declined,
            None,
        ),
        SecretOutcome::Canceled => (format!("Expired: {name}"), SecretCardOutcome::Expired, None),
    };
    let there = file.filter(|id| files.is_some_and(|files| files.iter().any(|f| f.id == *id)));
    let file_note = if file.is_none() || there.is_some() || files.is_none() {
        ""
    } else if age_ms >= ot_client::domain::SECRET_FILE_LIFE_MS {
        "File expired"
    } else if age_ms >= SETTLING_MS {
        "File removed"
    } else {
        ""
    };
    TurnItemView::SecretResolved {
        id,
        line,
        outcome,
        file_note: file_note.to_owned(),
        secret_id: there.map(|id| id.to_string()),
        can_remove: online && there.is_some(),
    }
}

/// How long a secret's file is still kept: "23h 59m left".
#[must_use]
pub fn secret_file_left(file: &ChatSecretFile, now_ms: i64) -> String {
    match file.expires_at.0 - now_ms {
        left if left < 60_000 => "Less than a minute left".to_owned(),
        left => format!("{} left", short_duration(left)),
    }
}

/// What the card says after an answer failed. `declining` sent no value.
pub(crate) fn not_sent(failure: &ClientFailure, declining: bool) -> String {
    let again = if declining { "Decline" } else { "Save" };
    match failure.kind {
        FailureKind::Unreachable => format!(
            "Not sent: the connection to OpenThrottle dropped. {again} again once it is back."
        ),
        FailureKind::TimedOut => {
            format!(
                "OpenThrottle did not answer in time, so this may not have arrived. {again} again."
            )
        }
        _ => failure.message.clone(),
    }
}
