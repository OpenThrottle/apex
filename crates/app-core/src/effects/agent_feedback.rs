//! Agents' reports about OpenThrottle (plan 01a2d21b): the list, the answers and the setting.

use ot_client::domain::{AgentFeedbackMode, SettingKey, SettingsScope};

use super::Out;
use crate::agent_feedback::Event as Feedback;
use crate::app::Event;
use crate::client::AppClient;
use crate::effect::Effect;
use crate::settings;

fn send(out: &Out, event: Feedback) {
    out.send(Event::Settings(settings::Event::AgentFeedback(event)));
}

pub(super) async fn perform<C: AppClient>(client: &C, effect: Effect, out: &Out) {
    match effect {
        Effect::LoadAgentFeedback { generation } => {
            let result = client.agent_feedback().await;
            send(out, Feedback::Loaded { generation, result });
        }
        Effect::LoadAgentFeedbackMode => {
            let mode = client
                .get_setting(SettingsScope::Global, SettingKey::FeedbackAgents)
                .await
                .map(|entry| {
                    entry
                        .value
                        .as_str()
                        .and_then(AgentFeedbackMode::parse)
                        .unwrap_or_default()
                });
            send(out, Feedback::ModeLoaded(mode));
        }
        Effect::ApproveAgentFeedback { id } => {
            let result = client.agent_feedback_approve(id).await.map(Box::new);
            send(out, Feedback::Answered { id, result });
        }
        Effect::DeclineAgentFeedback { id } => {
            let result = client.agent_feedback_decline(id).await.map(Box::new);
            send(out, Feedback::Answered { id, result });
        }
        Effect::SetAgentFeedbackMode { mode } => {
            let value = serde_json::Value::String(mode.as_str().to_owned());
            let saved = client
                .set_setting(SettingsScope::Global, SettingKey::FeedbackAgents, value)
                .await;
            send(out, Feedback::ModeSaved(saved.map(drop)));
        }
        _ => {}
    }
}
