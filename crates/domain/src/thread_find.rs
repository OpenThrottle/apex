//! Find in a thread (OT plan 01a29e9f, decisions 2 and 3): what of a turn can be found, and where
//! a query matches in it. One rule for the daemon (`chat.find` counts per turn) and the app (it
//! highlights, and recounts live turns), so the two always agree.
//!
//! Matching is plain and case-insensitive (Unicode lowercase), with no accent folding: "cafe" does
//! not match "café".

use std::ops::Range;

use crate::{ChatAgentEvent, ChatEvent, ChatRunOutcome};

/// The most characters of a tool's input or output a step's detail shows; the rest is cut, so it
/// cannot be found either.
pub const FIND_TOOL_TEXT_MAX: usize = 4000;

/// Which part of a turn a piece of searchable text is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindPieceKind {
    /// The user's prompt, or a message steered into the running turn.
    Prompt,
    /// The agent's reply text.
    Reply,
    Thought,
    ToolName,
    /// A tool call's input, as pretty JSON.
    ToolInput,
    ToolOutput,
    /// A permission, question, warning or error card.
    Card,
}

/// One piece of a turn's searchable text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindPiece {
    pub kind: FindPieceKind,
    /// The id of the tool call the piece belongs to (a tool's name, input and output), or of the
    /// permission or question request a card is.
    pub owner: Option<String>,
    pub text: String,
}

/// The matches of a query in one piece of text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindPieceMatches {
    /// The piece's index in [`turn_pieces`]' result.
    pub piece: usize,
    /// Byte ranges into the piece's text, in order, never overlapping.
    pub ranges: Vec<Range<usize>>,
}

fn piece(kind: FindPieceKind, owner: Option<&str>, text: impl Into<String>) -> Option<FindPiece> {
    let text = text.into();
    (!text.is_empty()).then(|| FindPiece {
        kind,
        owner: owner.map(str::to_owned),
        text,
    })
}

fn clipped(text: &str) -> String {
    text.chars().take(FIND_TOOL_TEXT_MAX).collect()
}

fn pretty(input: &serde_json::Value) -> String {
    if input.is_null() {
        String::new()
    } else {
        clipped(&serde_json::to_string_pretty(input).unwrap_or_default())
    }
}

/// A turn's searchable text in display order: its prompt, then its events' text in event order
/// (reply text, thoughts, each tool step's name, input and output, and the text of permission,
/// question, warning and error cards). Events that are not stored agent events are skipped.
#[must_use]
pub fn turn_pieces(prompt: &str, events: &[ChatEvent]) -> Vec<FindPiece> {
    let mut pieces: Vec<FindPiece> = piece(FindPieceKind::Prompt, None, prompt)
        .into_iter()
        .collect();
    for event in events {
        let Ok(agent) = serde_json::from_value::<ChatAgentEvent>(event.payload.clone()) else {
            continue;
        };
        agent_pieces(&agent, &mut pieces);
    }
    pieces
}

fn agent_pieces(event: &ChatAgentEvent, out: &mut Vec<FindPiece>) {
    use FindPieceKind as K;
    let mut add = |found: Option<FindPiece>| out.extend(found);
    match event {
        ChatAgentEvent::Text { text } => add(piece(K::Reply, None, text.as_str())),
        ChatAgentEvent::Thinking { text } => add(piece(K::Thought, None, text.as_str())),
        ChatAgentEvent::ToolCall { id, name, input } => {
            add(piece(K::ToolName, Some(id), name.as_str()));
            add(piece(K::ToolInput, Some(id), pretty(input)));
        }
        ChatAgentEvent::ToolResult { id, output, .. } => {
            add(piece(K::ToolOutput, Some(id), clipped(output)));
        }
        ChatAgentEvent::PermissionDenied { tool, message } => {
            add(piece(K::Card, None, tool.as_str()));
            add(piece(K::Card, None, message.as_str()));
        }
        ChatAgentEvent::Steered { text, .. } => add(piece(K::Prompt, None, text.as_str())),
        ChatAgentEvent::Warning { message, .. } => add(piece(K::Card, None, message.as_str())),
        ChatAgentEvent::McpSkipped { servers, .. } => {
            for line in crate::McpSkipped::grouped_warnings(servers) {
                add(piece(K::Card, None, line));
            }
        }
        ChatAgentEvent::PermissionRequested {
            request_id,
            tool,
            input,
            description,
            blocked_path,
        } => {
            let id = Some(request_id.as_str());
            add(piece(K::Card, id, tool.as_str()));
            add(piece(K::Card, id, description.clone().unwrap_or_default()));
            add(piece(K::Card, id, blocked_path.clone().unwrap_or_default()));
            add(piece(K::Card, id, pretty(input)));
        }
        ChatAgentEvent::QuestionAsked {
            request_id,
            questions,
        } => {
            let id = Some(request_id.as_str());
            for question in questions {
                add(piece(
                    K::Card,
                    id,
                    question.header.clone().unwrap_or_default(),
                ));
                add(piece(K::Card, id, question.question.as_str()));
                for option in &question.options {
                    add(piece(K::Card, id, option.label.as_str()));
                    add(piece(
                        K::Card,
                        id,
                        option.description.clone().unwrap_or_default(),
                    ));
                }
            }
        }
        ChatAgentEvent::QuestionAnswered {
            request_id,
            answers,
            ..
        } => {
            for answer in answers.iter().flat_map(|answers| answers.values()) {
                add(piece(K::Card, Some(request_id), answer.as_str()));
            }
        }
        ChatAgentEvent::SecretRequested { request_id, ask } => {
            let id = Some(request_id.as_str());
            add(piece(K::Card, id, ask.name.as_str()));
            add(piece(K::Card, id, ask.reason.as_str()));
        }
        ChatAgentEvent::SecretResolved {
            request_id,
            outcome: crate::SecretOutcome::Declined { note: Some(note) },
            ..
        } => add(piece(K::Card, Some(request_id), note.as_str())),
        ChatAgentEvent::Finished {
            outcome: ChatRunOutcome::Error { message } | ChatRunOutcome::ContextOverflow { message },
            ..
        } => add(piece(K::Card, None, message.as_str())),
        ChatAgentEvent::PermissionResolved { .. }
        | ChatAgentEvent::SecretResolved { .. }
        | ChatAgentEvent::SessionStarted { .. }
        | ChatAgentEvent::Compacted { .. }
        | ChatAgentEvent::Finished { .. } => {}
    }
}

/// The byte ranges of `text` that `query` matches: plain, case-insensitive, non-overlapping, left
/// to right. An empty query matches nothing.
#[must_use]
pub fn find_in_text(text: &str, query: &str) -> Vec<Range<usize>> {
    let needle: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    // The text lowercased, each char with the byte range of the original char it came from.
    let mut hay: Vec<char> = Vec::with_capacity(text.len());
    let mut origin: Vec<Range<usize>> = Vec::with_capacity(text.len());
    for (start, ch) in text.char_indices() {
        let span = start..start + ch.len_utf8();
        for lower in ch.to_lowercase() {
            hay.push(lower);
            origin.push(span.clone());
        }
    }
    let mut found = Vec::new();
    let mut at = 0;
    while at + needle.len() <= hay.len() {
        if hay[at..at + needle.len()] == needle[..] {
            let (start, end) = (origin[at].start, origin[at + needle.len() - 1].end);
            // A match that ends inside one char's lowercase expansion starts or ends mid-char:
            // keep it only when it covers whole chars.
            let whole = (at == 0 || origin[at - 1] != origin[at])
                && origin
                    .get(at + needle.len())
                    .is_none_or(|next| *next != origin[at + needle.len() - 1]);
            if whole {
                found.push(start..end);
                at += needle.len();
                continue;
            }
        }
        at += 1;
    }
    found
}

/// The matches of `query` in each of `pieces` that has any, in order.
#[must_use]
pub fn find_in_pieces(pieces: &[FindPiece], query: &str) -> Vec<FindPieceMatches> {
    pieces
        .iter()
        .enumerate()
        .filter_map(|(index, piece)| {
            let ranges = find_in_text(&piece.text, query);
            (!ranges.is_empty()).then_some(FindPieceMatches {
                piece: index,
                ranges,
            })
        })
        .collect()
}

/// How many times `query` matches in a turn.
#[must_use]
pub fn count_turn_matches(prompt: &str, events: &[ChatEvent], query: &str) -> usize {
    if query.is_empty() {
        return 0;
    }
    turn_pieces(prompt, events)
        .iter()
        .map(|piece| find_in_text(&piece.text, query).len())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChatId, UnixMillis};
    use serde_json::json;

    fn event(payload: serde_json::Value) -> ChatEvent {
        ChatEvent {
            id: 1,
            chat_id: ChatId::new_v7(),
            turn_id: None,
            kind: payload["kind"].as_str().unwrap_or_default().to_owned(),
            payload,
            at: UnixMillis(0),
        }
    }

    fn count(prompt: &str, events: &[serde_json::Value], query: &str) -> usize {
        let events: Vec<ChatEvent> = events.iter().cloned().map(event).collect();
        count_turn_matches(prompt, &events, query)
    }

    #[test]
    fn a_prompt_and_reply_text_match() {
        let reply = json!({"kind": "text", "text": "Found the needle here"});
        assert_eq!(count("Where is the needle?", &[], "needle"), 1);
        assert_eq!(count("no", std::slice::from_ref(&reply), "needle"), 1);
        assert_eq!(count("needle", &[reply], "needle"), 2);
    }

    #[test]
    fn thoughts_tool_steps_and_cards_match() {
        let thought = json!({"kind": "thinking", "text": "hmm, needle"});
        let call = json!({"kind": "toolCall", "id": "t1", "name": "Grep",
            "input": {"pattern": "needle"}});
        let result =
            json!({"kind": "toolResult", "id": "t1", "output": "a.rs: needle", "isError": false});
        let ask = json!({"kind": "permissionRequested", "requestId": "r1", "tool": "Bash",
            "input": {"command": "rm needle"}, "description": "removes the needle"});
        let warning = json!({"kind": "warning", "message": "no needle server"});
        let error =
            json!({"kind": "finished", "outcome": {"status": "error", "message": "needle failed"}});
        assert_eq!(count("", &[thought], "needle"), 1);
        assert_eq!(count("", std::slice::from_ref(&call), "grep"), 1);
        assert_eq!(count("", std::slice::from_ref(&call), "needle"), 1);
        assert_eq!(count("", &[call, result], "needle"), 2);
        assert_eq!(count("", &[ask], "needle"), 2);
        assert_eq!(count("", &[warning], "needle"), 1);
        assert_eq!(count("", &[error], "needle"), 1);
    }

    #[test]
    fn matching_ignores_case_but_not_accents() {
        assert_eq!(count("NeEdLe", &[], "nEEDLE"), 1);
        assert_eq!(count("Straße ÉCOLE", &[], "école"), 1);
        assert_eq!(count("a café", &[], "cafe"), 0);
        assert_eq!(count("a cafe", &[], "café"), 0);
    }

    #[test]
    fn several_matches_in_one_piece_count_separately() {
        assert_eq!(find_in_text("aaaa", "aa"), vec![0..2, 2..4]);
        assert_eq!(find_in_text("ab AB ab", "ab"), vec![0..2, 3..5, 6..8]);
        assert_eq!(count("one two one two one", &[], "one"), 3);
        assert_eq!(find_in_text("héllo héllo", "héllo"), vec![0..6, 7..13]);
    }

    #[test]
    fn an_empty_query_matches_nothing() {
        assert_eq!(count("anything", &[], ""), 0);
        assert!(find_in_text("anything", "").is_empty());
    }
}
