//! Wire types of the `chat.secrets` methods and `chat.startWithSecrets` (plan 01a2c5bb).

use std::fmt;

use ot_domain::{ChatId, ChatTurnId, McpField, UnixMillis};
use serde::{Deserialize, Deserializer, Serialize};

/// The variable an agent's `ot-mcp` reads its turn's grant from: an opaque token `otd` issued for
/// one chat turn, shown to `chat.secrets.request`. A loop run has none.
pub const TURN_GRANT_ENV: &str = "OT_TURN_GRANT";

/// Where an agent wants a secret to go.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SecretTarget {
    /// A private file the thread's shell commands read.
    #[default]
    File,
    /// A secret field of a configured MCP server, by the server's name.
    McpServer { server: String, field: McpField },
}

/// What `request_secret` sends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SecretRequest {
    /// The turn's grant ([`TURN_GRANT_ENV`]); none in a loop run.
    pub grant: Option<String>,
    /// The chat and turn the agent believes it is in. They must be the grant's.
    pub chat_id: Option<ChatId>,
    pub turn_id: Option<ChatTurnId>,
    pub name: String,
    pub reason: String,
    pub target: SecretTarget,
    /// Goes on waiting for this request instead of asking again.
    pub request_id: Option<String>,
}

/// Where a secret request stands. Never holds the value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SecretRequestState {
    /// Nobody has answered yet: call again with the id.
    Pending { request_id: String },
    /// It is in this file.
    File {
        path: String,
        expires_at: UnixMillis,
    },
    /// It was saved in this field of this MCP server.
    Saved { server: String, field: McpField },
    /// The user will not give it.
    Declined {
        #[serde(default)]
        note: Option<String>,
    },
    /// The turn ended before anybody answered.
    Canceled,
    /// It was given, and its file is no longer there.
    Gone,
}

/// The user's answer to a secret request.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SecretAnswer {
    /// The value, or an `op://` reference to it.
    Save { value: String },
    /// No, and why.
    Decline { note: Option<String> },
}

impl fmt::Debug for SecretAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Save { .. } => f.write_str("Save(<redacted>)"),
            Self::Decline { .. } => f.write_str("Decline"),
        }
    }
}

/// By hand: a derived one quotes what it was given in its errors, which are logged and sent back.
impl<'de> Deserialize<'de> for SecretAnswer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bad = |why: &str| serde::de::Error::custom(why);
        let given = serde_json::Value::deserialize(deserializer)
            .map_err(|_| bad("the answer is not JSON"))?;
        match given.get("kind").and_then(serde_json::Value::as_str) {
            Some("save") => match given.get("value").and_then(serde_json::Value::as_str) {
                Some(value) => Ok(Self::Save {
                    value: value.to_owned(),
                }),
                None => Err(bad("a saved answer needs a text value")),
            },
            Some("decline") => match given.get("note") {
                None | Some(serde_json::Value::Null) => Ok(Self::Decline { note: None }),
                Some(serde_json::Value::String(note)) => Ok(Self::Decline {
                    note: Some(note.clone()),
                }),
                Some(_) => Err(bad("a note is a text")),
            },
            _ => Err(bad("an answer's kind is save or decline")),
        }
    }
}

/// A secret's value. Printing it shows nothing of it.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct SecretText(String);

impl SecretText {
    #[must_use]
    pub const fn new(value: String) -> Self {
        Self(value)
    }

    /// The value itself. Never print, log or store it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// As [`Self::expose`].
    #[must_use]
    pub fn into_exposed(self) -> String {
        self.0
    }
}

impl fmt::Debug for SecretText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// A secret the user gives a thread unasked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewChatSecret {
    /// Also the file's name.
    pub name: String,
    /// The value, or an `op://` reference to it.
    pub value: SecretText,
    /// Take the place of the thread's live secret of that name; without it, one is a refusal.
    pub replace: bool,
}

/// By hand, as [`SecretAnswer`]'s: no error quotes what was given.
impl<'de> Deserialize<'de> for NewChatSecret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bad = |why: &str| serde::de::Error::custom(why);
        let given = serde_json::Value::deserialize(deserializer)
            .map_err(|_| bad("the secret is not JSON"))?;
        let text = |key: &str| {
            let text = given.get(key).and_then(serde_json::Value::as_str);
            text.map(str::to_owned)
        };
        let replace = match given.get("replace") {
            None | Some(serde_json::Value::Null) => Some(false),
            Some(replace) => replace.as_bool(),
        };
        match (text("name"), text("value"), replace) {
            (Some(name), Some(value), Some(replace)) => Ok(Self {
                name,
                value: SecretText(value),
                replace,
            }),
            _ => Err(bad(
                "a secret has a text name, a text value and maybe a true or false replace",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_given_secret_round_trips_and_never_shows_its_value() -> Result<(), serde_json::Error> {
        let secret = NewChatSecret {
            name: "KEY".to_owned(),
            value: SecretText::new(VALUE.to_owned()),
            replace: true,
        };
        let json = serde_json::to_string(&secret)?;
        assert_eq!(serde_json::from_str::<NewChatSecret>(&json)?, secret);
        assert!(!format!("{secret:?}").contains(VALUE));
        for bad in [
            format!("\"{VALUE}\""),
            format!(r#"{{"name":"KEY","value":["{VALUE}"]}}"#),
            format!(r#"{{"name":["{VALUE}"],"value":"x"}}"#),
            format!(r#"{{"name":"KEY","value":"x","replace":"{VALUE}"}}"#),
        ] {
            let taken = serde_json::from_str::<NewChatSecret>(&bad);
            let err = taken.expect_err("a refusal").to_string();
            assert!(!err.contains(VALUE), "{err}");
        }
        Ok(())
    }

    const VALUE: &str = "hunter2-hunter2";

    #[test]
    fn an_answer_round_trips_and_never_shows_its_value() -> Result<(), serde_json::Error> {
        for answer in [
            SecretAnswer::Save {
                value: VALUE.to_owned(),
            },
            SecretAnswer::Decline { note: None },
            SecretAnswer::Decline {
                note: Some("later".to_owned()),
            },
        ] {
            let json = serde_json::to_string(&answer)?;
            assert_eq!(serde_json::from_str::<SecretAnswer>(&json)?, answer);
            assert!(!format!("{answer:?}").contains(VALUE));
        }
        for bad in [
            format!("\"{VALUE}\""),
            format!(r#"{{"kind":"{VALUE}"}}"#),
            format!(r#"{{"kind":"save","value":["{VALUE}"]}}"#),
            format!(r#"{{"kind":"save","{VALUE}":1}}"#),
            format!(r#"{{"kind":"decline","note":["{VALUE}"]}}"#),
        ] {
            let taken = serde_json::from_str::<SecretAnswer>(&bad);
            let err = taken.expect_err("a refusal").to_string();
            assert!(!err.contains(VALUE), "{err}");
        }
        Ok(())
    }
}
