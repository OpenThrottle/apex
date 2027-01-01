//! request_secret (plan 01a2c5bb): ask the user for a key or password without it entering the chat.
//! `otd` keeps the request and gets the value; what comes back here is where the value went.

use std::sync::Arc;

use ot_client::domain::{ChatId, ChatTurnId, McpField};
use ot_client::{OtApiClient, SecretRequest, SecretRequestState, SecretTarget, TURN_GRANT_ENV};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, id, to_json, tool};

/// The variables a chat turn's agent gets with its chat's and turn's ids (`ot_chat::CHAT_ID_ENV`,
/// `CHAT_TURN_ID_ENV`). Some agents do not pass them on; the grant alone names the turn.
const CHAT_ID_ENV: &str = "OT_CHAT_ID";
const CHAT_TURN_ID_ENV: &str = "OT_CHAT_TURN_ID";

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![tool::<RequestSecret, _, _>(
        "request_secret",
        "Ask the user for a secret you need: an API key, a token, a password. Always use this in \
         place of asking for one in your reply, and never ask the user to paste a secret into the \
         chat. The user answers in the OpenThrottle app, and you never get the value itself. \
         By default it is saved to a private file and you get the file's path: read it inside the \
         command that needs it, `KEY=\"$(cat <path>)\" command`, and do not print it, copy it or write \
         it anywhere else. The file is deleted after 24 hours, or when the thread is archived. With \
         `destination` the value is saved in a secret field of an MCP server instead, and you are told \
         only that it was. A call waits about 20 seconds. When the result says pending, call again \
         with the same name and the `requestId` it gives, as often as needed, and do not end your \
         turn: that cancels the request. In an unattended run it is refused at once: then stop and \
         name the missing secret in your report.",
        request_secret,
    )]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RequestSecret {
    /// What the secret is called, as an environment variable would be: letters, digits and
    /// underscores, such as STRIPE_KEY. Never the secret itself.
    name: String,
    /// Why you need it and what you will do with it, in a sentence. The user reads this.
    reason: String,
    /// Where the value goes. Leave it out for a private file.
    destination: Option<Destination>,
    /// The requestId of a pending result, to go on waiting for that request.
    request_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Destination {
    kind: DestinationKind,
    /// For mcpServer: the name of an MCP server that is set up in OpenThrottle.
    server: Option<String>,
    /// For mcpServer: the secret environment variable of that server to save the value in.
    env: Option<String>,
    /// For mcpServer: the secret header of that server to save the value in.
    header: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum DestinationKind {
    File,
    McpServer,
}

fn target(destination: Option<Destination>) -> Result<SecretTarget, ToolError> {
    let Some(to) = destination else {
        return Ok(SecretTarget::File);
    };
    match (to.kind, to.server, to.env, to.header) {
        (DestinationKind::File, None, None, None) => Ok(SecretTarget::File),
        (DestinationKind::File, ..) => Err(ToolError::new(
            "a file destination takes no server, env or header",
        )),
        (DestinationKind::McpServer, Some(server), Some(env), None) => {
            Ok(SecretTarget::McpServer {
                server,
                field: McpField::Env(env),
            })
        }
        (DestinationKind::McpServer, Some(server), None, Some(header)) => {
            Ok(SecretTarget::McpServer {
                server,
                field: McpField::Header(header),
            })
        }
        (DestinationKind::McpServer, ..) => Err(ToolError::new(
            "an mcpServer destination needs `server`, and either `env` or `header`",
        )),
    }
}

fn env(name: &str) -> Option<String> {
    let value = std::env::var(name).ok()?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

async fn request_secret(shared: Arc<Shared>, args: RequestSecret) -> ToolResult {
    let request = SecretRequest {
        grant: env(TURN_GRANT_ENV),
        chat_id: env(CHAT_ID_ENV)
            .map(|chat| id::<ChatId>(CHAT_ID_ENV, &chat))
            .transpose()?,
        turn_id: env(CHAT_TURN_ID_ENV)
            .map(|turn| id::<ChatTurnId>(CHAT_TURN_ID_ENV, &turn))
            .transpose()?,
        name: args.name.trim().to_owned(),
        reason: args.reason,
        target: target(args.destination)?,
        request_id: args.request_id,
    };
    let name = request.name.clone();
    let state = shared.client().await?.chat_secrets_request(request).await?;
    told(&name, &state)
}

/// What the agent is told of `state`. There is no value in it to tell.
fn told(name: &str, state: &SecretRequestState) -> ToolResult {
    let text = match state {
        SecretRequestState::Pending { request_id } => format!(
            "pending: the user has not answered yet. Call request_secret again with name {name} and \
             requestId {request_id} to go on waiting. Do not end your turn: that cancels the request."
        ),
        SecretRequestState::File { path, .. } => {
            let quoted = format!("'{}'", path.replace('\'', "'\\''"));
            format!(
                "{name} is in the private file {path}. Read it inside the command that needs it, for \
                 example `{name}=\"$(cat {quoted})\" command`. Do not print it, copy it or write it \
                 anywhere else. The file is deleted after 24 hours, or when the thread is archived."
            )
        }
        SecretRequestState::Saved { server, field } => format!(
            "{name} was saved in {field} of the MCP server {server}. It applies from the next agent \
             session, not in this one."
        ),
        SecretRequestState::Declined { note } => {
            let note = note
                .as_ref()
                .map(|note| format!(" They said: {note}"))
                .unwrap_or_default();
            format!(
                "The user declined to give {name}.{note} Do not ask for it again: go on without it, or say what you could not do."
            )
        }
        SecretRequestState::Canceled => {
            format!("The request for {name} was canceled: the turn it was made in is ending.")
        }
        SecretRequestState::Gone => format!(
            "The user gave {name}, but its file is no longer there. Call request_secret again without \
             requestId if you still need it."
        ),
    };
    let mut data = to_json(state)?;
    if let Some(data) = data.as_object_mut() {
        data.insert("name".to_owned(), json!(name));
    }
    Ok(Outcome::new(text, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn destination(json: serde_json::Value) -> Result<SecretTarget, String> {
        let to = serde_json::from_value(json).map_err(|err| err.to_string())?;
        target(Some(to)).map_err(|err| err.to_string())
    }

    #[test]
    fn a_destination_is_a_file_or_one_field_of_a_server() {
        assert!(matches!(target(None), Ok(SecretTarget::File)));
        assert_eq!(destination(json!({"kind": "file"})), Ok(SecretTarget::File));
        assert_eq!(
            destination(json!({"kind": "mcpServer", "server": "github", "env": "TOKEN"})),
            Ok(SecretTarget::McpServer {
                server: "github".to_owned(),
                field: McpField::Env("TOKEN".to_owned()),
            })
        );
        for bad in [
            json!({"kind": "file", "server": "github"}),
            json!({"kind": "mcpServer"}),
            json!({"kind": "mcpServer", "server": "github"}),
            json!({"kind": "mcpServer", "server": "github", "env": "A", "header": "B"}),
        ] {
            assert!(destination(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_path_is_quoted_for_the_shell() -> Result<(), ToolError> {
        let state = SecretRequestState::File {
            path: "/a b/it's/KEY".to_owned(),
            expires_at: ot_client::domain::UnixMillis(0),
        };
        let told = told("KEY", &state)?;
        assert!(
            told.text
                .contains(r#"KEY="$(cat '/a b/it'\''s/KEY')" command"#),
            "{}",
            told.text
        );
        Ok(())
    }
}
