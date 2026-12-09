//! The pure rules of the chat import: how v1's conversation rows become apex chat rows and events.
//!
//! v1 stores a turn as two rows, a `user` message and an `assistant` message. The assistant row's
//! `content` is the reply text and its `tool_metadata` is `{ "events": [...] }`, the non-text
//! chunks the stream emitted (written by v1's `conversation-stream.service.ts`). Each event is
//! `{ delta, kind, metadata }`:
//!
//! | v1 `kind` | metadata | becomes |
//! | --- | --- | --- |
//! | `thinking` | (`delta` is the text; consecutive deltas are joined) | `thinking` |
//! | `tool_call` | `callId`, `name`/`toolName`, `toolCall` (the input) | `toolCall` |
//! | `tool_result` | `callId`, `isError`, `toolCall` (the output) | `toolResult` |
//! | `text` | `bodyOffset`: where a text segment starts in `content` | `text` (the segment) |
//! | `usage` | `totalCostUsd`, `error`, `deniedActions` | turn cost and failure; `permissionDenied` per denied action |
//!
//! A tool call is announced when its block starts (no input yet) and again, with the same
//! `callId`, once the input is complete; the two become one `toolCall`. Everything else
//! (`session`, `keepalive`, `permission_request`, `usage_limit`, `account_error`) is dropped.

use ot_store::domain::ChatAgentEvent;
use serde_json::Value;

use crate::v1::ConversationMessage;

/// The backends v1 names that apex has a driver for, and keeps a resume id for. v1 stores a
/// backend's session in the conversation metadata under `<backend>SessionId` (v1's
/// `sessionMetadataKey`): Claude's session id, Codex's `thread_id` (`codexSessionId`) and the agy
/// conversation id (`antigravitySessionId`), and the cursor-agent chat id v1 minted with
/// `create-chat` (`cursorSessionId`), which `--resume` takes as it is, and the grok and OpenCode
/// session ids (`grokSessionId`, `opencodeSessionId`, each from the CLI's own local store). A v1
/// backend apex has no driver for keeps that driver id and no resume id, so its chats can be read
/// but not continued.
const RESUMABLE: [&str; 6] = [
    "claude",
    "codex",
    "antigravity",
    "cursor",
    "grok",
    "opencode",
];

/// The driver of a v1 conversation: the backend whose `<name>SessionId` its metadata holds
/// (`claude` first), else the recorded provider, else `claude` (v1's default backend). The
/// name is kept as v1 wrote it, whether or not apex has that driver.
pub(crate) fn driver(provider: Option<&str>, metadata: &Value) -> String {
    if let Some(object) = metadata.as_object() {
        if object.get("claudeSessionId").is_some_and(Value::is_string) {
            return "claude".to_owned();
        }
        let mut keys: Vec<&String> = object.keys().collect();
        keys.sort();
        for key in keys {
            if let Some(name) = key.strip_suffix("SessionId")
                && !name.is_empty()
                && object[key].is_string()
            {
                return name.to_lowercase();
            }
        }
    }
    provider
        .map(str::trim)
        .filter(|provider| !provider.is_empty())
        .map_or_else(|| "claude".to_owned(), str::to_lowercase)
}

/// The id to resume the conversation with: the `<driver>SessionId` of a driver apex has (claude,
/// codex, antigravity, cursor, grok, opencode). A driver apex does not have gets none.
pub(crate) fn resume_session(driver: &str, metadata: &Value) -> Option<String> {
    RESUMABLE
        .contains(&driver)
        .then(|| {
            metadata
                .get(format!("{driver}SessionId"))?
                .as_str()
                .map(str::to_owned)
        })
        .flatten()
        .filter(|id| !id.is_empty())
}

/// One user prompt with the assistant replies that follow it.
#[derive(Debug)]
pub(crate) struct TurnRows<'a> {
    pub user: &'a ConversationMessage,
    pub replies: Vec<&'a ConversationMessage>,
}

/// Pair a conversation's messages (in `sort_order`) into turns. A message that is not part of a
/// turn comes back with the reason it was left out.
pub(crate) fn pair<'a>(
    messages: &[&'a ConversationMessage],
) -> (
    Vec<TurnRows<'a>>,
    Vec<(&'a ConversationMessage, &'static str)>,
) {
    let mut turns: Vec<TurnRows<'a>> = Vec::new();
    let mut left = Vec::new();
    for &message in messages {
        match message.role.as_str() {
            "user" => turns.push(TurnRows {
                user: message,
                replies: Vec::new(),
            }),
            "assistant" => match turns.last_mut() {
                Some(turn) => turn.replies.push(message),
                None => left.push((message, "assistant reply with no prompt before it")),
            },
            _ => left.push((message, "not a user or assistant message")),
        }
    }
    (turns, left)
}

/// What one assistant message holds, in apex terms.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Reply {
    pub events: Vec<ChatAgentEvent>,
    /// The error the reply records, which makes its turn `FAILED`.
    pub error: Option<String>,
    pub cost_usd: Option<f64>,
}

/// Map an assistant message's content and `tool_metadata` to chat events.
pub(crate) fn reply(content: &str, tool_metadata: Option<&str>) -> Reply {
    let raw: Vec<Value> = tool_metadata
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|value| match value.get("events")? {
            Value::Array(events) => Some(events.clone()),
            _ => None,
        })
        .unwrap_or_default();

    // Text segments start at the offsets the `text` markers name (UTF-16 units, as JavaScript
    // counts them). Without markers the whole content is one segment, after the other events.
    let mut offsets: Vec<usize> = raw
        .iter()
        .filter(|event| event["kind"] == "text")
        .filter_map(|event| event["metadata"]["bodyOffset"].as_u64())
        .filter_map(|offset| usize::try_from(offset).ok())
        .collect();
    offsets.sort_unstable();
    offsets.dedup();
    let segment = |index: usize| -> &str {
        let start = byte_index(content, offsets[index]);
        let end = offsets
            .get(index + 1)
            .map_or(content.len(), |next| byte_index(content, *next));
        content.get(start..end.max(start)).unwrap_or("").trim()
    };

    let mut out = Reply::default();
    let mut thinking = String::new();
    let mut calls: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut segments_emitted = 0;
    if let Some(&first) = offsets.first() {
        let head = content
            .get(..byte_index(content, first))
            .unwrap_or("")
            .trim();
        if !head.is_empty() {
            out.events.push(ChatAgentEvent::Text {
                text: head.to_owned(),
            });
        }
    }

    for event in &raw {
        let metadata = &event["metadata"];
        let kind = event["kind"].as_str().unwrap_or_default();
        if kind != "thinking" && !thinking.is_empty() {
            out.events.push(ChatAgentEvent::Thinking {
                text: std::mem::take(&mut thinking),
            });
        }
        match kind {
            "thinking" => thinking.push_str(event["delta"].as_str().unwrap_or_default()),
            "text" => {
                if metadata["bodyOffset"].as_u64().is_some() && segments_emitted < offsets.len() {
                    let text = segment(segments_emitted);
                    segments_emitted += 1;
                    if !text.is_empty() {
                        out.events.push(ChatAgentEvent::Text {
                            text: text.to_owned(),
                        });
                    }
                }
            }
            "tool_call" => {
                let call_id = metadata["callId"].as_str().map(str::to_owned);
                let input = metadata.get("toolCall").filter(|input| !input.is_null());
                let existing = call_id.as_ref().and_then(|id| calls.get(id)).copied();
                if let Some(index) = existing {
                    if let (Some(input), Some(ChatAgentEvent::ToolCall { input: slot, .. })) =
                        (input, out.events.get_mut(index))
                    {
                        *slot = input.clone();
                    }
                    continue;
                }
                let id = call_id
                    .clone()
                    .unwrap_or_else(|| format!("call-{}", out.events.len()));
                let name = metadata["name"]
                    .as_str()
                    .or_else(|| metadata["toolName"].as_str())
                    .unwrap_or("unknown")
                    .to_owned();
                calls.insert(id.clone(), out.events.len());
                out.events.push(ChatAgentEvent::ToolCall {
                    id,
                    name,
                    input: input.cloned().unwrap_or(Value::Null),
                });
            }
            "tool_result" => {
                let Some(id) = metadata["callId"].as_str() else {
                    continue;
                };
                let output = match metadata.get("toolCall") {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(text)) => text.clone(),
                    Some(other) => other.to_string(),
                };
                out.events.push(ChatAgentEvent::ToolResult {
                    id: id.to_owned(),
                    output,
                    is_error: metadata["isError"].as_bool().unwrap_or(false),
                });
            }
            "usage" => {
                if let Some(cost) = metadata["totalCostUsd"].as_f64() {
                    *out.cost_usd.get_or_insert(0.0) += cost;
                }
                if let Some(message) = metadata["error"].as_str().filter(|m| !m.is_empty()) {
                    out.error = Some(message.to_owned());
                }
                if let Some(denied) = metadata["deniedActions"].as_array() {
                    for action in denied.iter().filter_map(Value::as_str) {
                        out.events.push(ChatAgentEvent::PermissionDenied {
                            tool: action.to_owned(),
                            message: format!("permission denied: {action}"),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    if !thinking.is_empty() {
        out.events.push(ChatAgentEvent::Thinking { text: thinking });
    }
    if offsets.is_empty() && !content.trim().is_empty() {
        out.events.push(ChatAgentEvent::Text {
            text: content.to_owned(),
        });
    }
    out
}

/// The byte index of the `units`-th UTF-16 unit of `text`, clamped to the text.
fn byte_index(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (index, ch) in text.char_indices() {
        if seen >= units {
            return index;
        }
        seen += ch.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_driver_follows_the_session_key() {
        assert_eq!(
            driver(Some("openai"), &json!({"claudeSessionId": "s"})),
            "claude"
        );
        assert_eq!(
            driver(Some("openai"), &json!({"codexSessionId": "s"})),
            "codex"
        );
        assert_eq!(driver(Some("Cursor"), &json!({})), "cursor");
        assert_eq!(driver(None, &Value::Null), "claude");
        assert_eq!(
            resume_session("claude", &json!({"claudeSessionId": "abc"})).as_deref(),
            Some("abc")
        );
        assert_eq!(
            resume_session("codex", &json!({"codexSessionId": "abc"})).as_deref(),
            Some("abc")
        );
    }

    #[test]
    fn each_registered_driver_keeps_its_own_session_id() {
        let meta = json!({"codexSessionId": "thread-1", "antigravitySessionId": "conv-1"});
        assert_eq!(driver(Some("openai"), &meta), "antigravity", "sorted keys");
        assert_eq!(resume_session("codex", &meta).as_deref(), Some("thread-1"));
        assert_eq!(
            resume_session("antigravity", &meta).as_deref(),
            Some("conv-1")
        );
        assert_eq!(resume_session("claude", &meta), None, "another driver's id");
        assert_eq!(
            resume_session("codex", &json!({"codexSessionId": ""})),
            None
        );
    }

    #[test]
    fn deferred_drivers_keep_their_id_and_no_resume() {
        for name in ["someday", "gemini"] {
            let meta = json!({ format!("{name}SessionId"): "s-1" });
            assert_eq!(driver(Some("openai"), &meta), name);
            assert_eq!(driver(Some(name), &json!({})), name);
            assert_eq!(resume_session(name, &meta), None);
        }
    }

    #[test]
    fn an_opencode_chat_resumes_by_its_session() {
        let meta = json!({"opencodeSessionId": "ses_1"});
        assert_eq!(driver(Some("openai"), &meta), "opencode");
        assert_eq!(resume_session("opencode", &meta).as_deref(), Some("ses_1"));
    }

    #[test]
    fn a_cursor_chat_resumes_by_the_id_v1_minted() {
        let meta = json!({"cursorSessionId": "1bed510b-0000-4000-8000-000000000000"});
        assert_eq!(driver(Some("openai"), &meta), "cursor");
        assert_eq!(
            resume_session("cursor", &meta).as_deref(),
            Some("1bed510b-0000-4000-8000-000000000000")
        );
    }

    #[test]
    fn a_plain_reply_is_one_text_event() {
        let mapped = reply("hello", None);
        assert_eq!(
            mapped.events,
            [ChatAgentEvent::Text {
                text: "hello".to_owned()
            }]
        );
    }

    #[test]
    fn tool_events_map_and_interleave_with_text() {
        let metadata = json!({"events": [
            {"delta": "", "kind": "text", "metadata": {"bodyOffset": 0}},
            {"delta": "pl", "kind": "thinking", "metadata": null},
            {"delta": "an", "kind": "thinking", "metadata": null},
            {"delta": "", "kind": "tool_call", "metadata": {"callId": "c1", "name": "Read", "index": 1}},
            {"delta": "", "kind": "tool_call", "metadata": {"callId": "c1", "name": "Read", "toolCall": {"path": "a"}}},
            {"delta": "", "kind": "tool_result", "metadata": {"callId": "c1", "isError": false, "toolCall": "file"}},
            {"delta": "", "kind": "text", "metadata": {"bodyOffset": 6}},
            {"delta": "", "kind": "usage", "metadata": {"totalCostUsd": 0.25, "error": "boom", "deniedActions": ["Bash"]}},
        ]})
        .to_string();
        let mapped = reply("Look.\n\nDone é", Some(&metadata));
        assert_eq!(mapped.error.as_deref(), Some("boom"));
        assert_eq!(mapped.cost_usd, Some(0.25));
        let kinds: Vec<&str> = mapped.events.iter().map(ChatAgentEvent::kind).collect();
        assert_eq!(
            kinds,
            [
                "text",
                "thinking",
                "toolCall",
                "toolResult",
                "text",
                "permissionDenied"
            ]
        );
        assert!(matches!(
            &mapped.events[1],
            ChatAgentEvent::Thinking { text } if text == "plan"
        ));
        assert!(matches!(
            &mapped.events[2],
            ChatAgentEvent::ToolCall { input, .. } if *input == json!({"path": "a"})
        ));
        assert!(matches!(
            &mapped.events[4],
            ChatAgentEvent::Text { text } if text == "Done é"
        ));
    }
}
