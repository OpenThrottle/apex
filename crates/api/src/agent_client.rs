//! Outside-agent clients over the wire (OT plan 01a23a7f): the token handed out when one is issued
//! or renewed, and what ot-mcp sends to present it.

use ot_domain::{AgentClient, AgentClientKind, AgentTier};
use serde::{Deserialize, Serialize};

/// The environment variable that carries an outside agent's token to the `ot-mcp` it spawns.
/// `ot mcp install` writes it into the agent's MCP config; `ot-mcp` presents it to otd as
/// `Authorization: Bearer <token>` on [`AGENT_PATH`](crate::AGENT_PATH).
pub const AGENT_TOKEN_ENV: &str = "OT_MCP_TOKEN";

/// What `agentClient.issue` takes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewAgentClient {
    /// What to call it, 1 to 64 characters.
    pub name: String,
    pub kind: AgentClientKind,
    pub tier: AgentTier,
}

/// What `agentClient.issue` and `agentClient.renew` return. The token is shown once: otd keeps
/// only its hash.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuedAgentClient {
    pub client: AgentClient,
    /// The bearer token `ot-mcp` presents, through [`AGENT_TOKEN_ENV`].
    pub token: String,
}

impl std::fmt::Debug for IssuedAgentClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedAgentClient")
            .field("client", &self.client)
            .field("token", &"<redacted>")
            .finish()
    }
}
