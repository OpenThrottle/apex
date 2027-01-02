//! send_feedback (plan 01a2d21b): the agent writes a report about OpenThrottle itself. `otd`
//! scrubs it and keeps it pending until the user approves or declines it, so the call never waits.
//!
//! The tool is listed by the `feedback.agents` setting: not at all when it is off, and saying to
//! call it only when the user asks under `whenAsked`.

use std::sync::Arc;
use std::time::Duration;

use ot_client::domain::{
    AgentFeedbackKind, AgentFeedbackMode, ChatId, ChatTurnId, NewAgentFeedback, RunId,
    ScopedSetting, SettingKey, SettingsScope,
};
use ot_client::{OtApiClient, TURN_GRANT_ENV};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolResult, id, tool, wrap};

pub(crate) const NAME: &str = "send_feedback";

/// How long listing the tools waits for `otd` to say what the setting is.
const MODE_WAIT: Duration = Duration::from_secs(5);

const ABOUT: &str = "\
Send a report to the OpenThrottle project about OpenThrottle itself: its tools, commands or \
instructions. Never about the user's own code or project. Use your own words, and never quote \
messages, code, file names or people: the report becomes a public GitHub issue once the user \
approves it. The call returns at once and nothing is filed without that approval.";

const ONLY_WHEN_ASKED: &str = " Call it only when the user asks you to send feedback.";

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![tool::<SendFeedback, _, _>(
        NAME,
        description(AgentFeedbackMode::default()),
        send_feedback,
    )]
}

/// What the tool says of itself under `mode`.
fn description(mode: AgentFeedbackMode) -> String {
    match mode {
        AgentFeedbackMode::WhenAsked => format!("{ABOUT}{ONLY_WHEN_ASKED}"),
        AgentFeedbackMode::Off | AgentFeedbackMode::OnProblems => ABOUT.to_owned(),
    }
}

/// The description to list the tool with, or `None` to leave it out. When `otd` cannot say, the
/// setting's default: `otd` holds a report to the setting whatever is listed.
pub(crate) async fn listed(shared: &Shared) -> Option<String> {
    let mode = tokio::time::timeout(MODE_WAIT, mode(shared))
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    (mode != AgentFeedbackMode::Off).then(|| description(mode))
}

async fn mode(shared: &Shared) -> Option<AgentFeedbackMode> {
    let client = shared.client().await.ok()?;
    let inspected = client
        .settings_inspect(
            ScopedSetting::Key(SettingKey::FeedbackAgents),
            SettingsScope::Global,
        )
        .await
        .ok()?;
    let layer = inspected.layers.iter().find(|layer| layer.in_effect)?;
    AgentFeedbackMode::parse(layer.value.as_str()?)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SendFeedback {
    /// What sort of report this is.
    kind: Kind,
    /// The tool or `ot` command it is about, or `general`. At most 80 characters.
    subject: String,
    /// What you expected, in your own words.
    expected: String,
    /// What happened instead, in your own words.
    actual: String,
    /// How you got past it, if you did.
    #[serde(default)]
    workaround: String,
    /// Whether the user asked you to send this.
    user_asked: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Kind {
    /// Something is broken.
    Bug,
    /// A tool, command or instruction is unclear.
    Confusing,
    /// Something you needed does not exist.
    Missing,
    Other,
}

impl From<Kind> for AgentFeedbackKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Bug => Self::Bug,
            Kind::Confusing => Self::Confusing,
            Kind::Missing => Self::Missing,
            Kind::Other => Self::Other,
        }
    }
}

fn env(name: &str) -> Option<String> {
    let value = std::env::var(name).ok()?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

async fn send_feedback(shared: Arc<Shared>, args: SendFeedback) -> ToolResult {
    // The variables a chat turn's or a loop run's agent gets; an id that does not read is left out
    // rather than losing the report.
    let report = NewAgentFeedback {
        kind: args.kind.into(),
        subject: args.subject,
        expected: args.expected,
        actual: args.actual,
        workaround: args.workaround,
        user_asked: args.user_asked,
        grant: env(TURN_GRANT_ENV),
        chat_id: env("OT_CHAT_ID").and_then(|chat| id::<ChatId>("OT_CHAT_ID", &chat).ok()),
        turn_id: env("OT_CHAT_TURN_ID")
            .and_then(|turn| id::<ChatTurnId>("OT_CHAT_TURN_ID", &turn).ok()),
        run_id: env("OT_RUN_ID").and_then(|run| id::<RunId>("OT_RUN_ID", &run).ok()),
        driver: None,
    };
    let kept = shared.client().await?.agent_feedback_submit(report).await?;
    Ok(Outcome::new(
        "Waiting for the user's approval; do not wait or send it another way. Carry on with your \
         work.",
        wrap("feedback", &kept)?,
    ))
}
