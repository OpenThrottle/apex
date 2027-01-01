//! An agent's event without the live secrets of its thread (plan 01a2c5bb). The store scrubs what it
//! writes; the runner does too, because it also keeps what the agent said: the reply a title, a
//! task's summary and the goal are judged by, a compaction's summary, a failure's text.

use ot_agents::{AgentEvent, Outcome, SubagentOutcome};
use ot_store::Scrubber;

pub(crate) fn scrub_event(mut event: AgentEvent, scrubber: &Scrubber) -> AgentEvent {
    let optional = |text: &mut Option<String>| {
        if let Some(text) = text {
            scrubber.string(text);
        }
    };
    match &mut event {
        AgentEvent::Text(text) | AgentEvent::Thinking(text) => scrubber.string(text),
        AgentEvent::ToolCall { input, .. } => scrubber.json(input),
        AgentEvent::ToolResult { output, .. } => scrubber.string(output),
        AgentEvent::Compacted { summary, .. } => optional(summary),
        AgentEvent::PermissionDenied { message, .. } => scrubber.string(message),
        AgentEvent::Finished {
            outcome, result, ..
        } => {
            optional(result);
            match outcome {
                Outcome::Error { message } | Outcome::ContextOverflow { message } => {
                    scrubber.string(message);
                }
                Outcome::Success | Outcome::UsageLimited(_) => {}
            }
        }
        AgentEvent::SubagentStarted { title, prompt, .. } => {
            scrubber.string(title);
            optional(prompt);
        }
        AgentEvent::Subagent { event, .. } => {
            let inner = std::mem::replace(&mut **event, AgentEvent::Text(String::new()));
            **event = scrub_event(inner, scrubber);
        }
        AgentEvent::SubagentEnded { outcome, .. } => {
            if let SubagentOutcome::Failed { message } = outcome {
                optional(message);
            }
        }
        // The store scrubs these two as they stream: a value can be split across pieces.
        AgentEvent::TextDelta(_) | AgentEvent::ToolOutput { .. }
        // And these where it records them: its saved rules read the request as it was made.
        | AgentEvent::PermissionRequested { .. } | AgentEvent::QuestionAsked { .. }
        // Nothing the agent wrote, or nothing that is kept.
        | AgentEvent::Commands(_) | AgentEvent::Steered { .. }
        | AgentEvent::SessionStarted { .. } | AgentEvent::Other { .. } => {}
    }
    event
}
