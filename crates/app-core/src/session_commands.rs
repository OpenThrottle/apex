//! Agent session controls inside one chat (plan 01a2344c): `/clear`, `/compact` and restarting the
//! agent session, offered in the composer's `/` menu ([`crate::slash_commands`]) and the chat
//! menu, and the dividers the thread draws where one session ends and the next begins.

use ot_client::domain::{AgentSession, AgentSessionEnd};

/// A command that changes which agent session a chat's next turn runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionCommand {
    /// Start the next turn with no context (`chat.clear`).
    Clear,
    /// Shrink the context to a summary (`chat.compact`).
    Compact,
    /// Resume the same session in a new CLI process, loading new skills, plugins and MCP servers
    /// (`chat.restart`).
    Restart,
    /// Start a new thread from the last completed reply (`chat.fork`), and open it.
    Fork,
}

impl SessionCommand {
    /// Every command, in menu order.
    pub const ALL: [Self; 4] = [Self::Clear, Self::Compact, Self::Restart, Self::Fork];

    /// What the `/` menu matches and shows, without the slash.
    #[must_use]
    pub const fn slash_name(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Compact => "compact",
            Self::Restart => "restart",
            Self::Fork => "fork",
        }
    }

    /// The chat menu's label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Clear => "Clear context",
            Self::Compact => "Compact context",
            Self::Restart => "Restart agent session",
            Self::Fork => "Fork thread",
        }
    }

    /// One line for the `/` menu.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Clear => "Start fresh: earlier turns stay visible but are not sent",
            Self::Compact => "Shrink the context to a summary and carry on",
            Self::Restart => "Reload skills, plugins and MCP servers, keeping the context",
            Self::Fork => "Start a new thread from the last reply; text after it is its draft",
        }
    }

    /// The command a draft is, when it is exactly one (`/clear`, any case, spaces around), or
    /// `/fork` with the fork's first draft after it.
    #[must_use]
    pub fn parse(draft: &str) -> Option<Self> {
        let name = draft.trim().strip_prefix('/')?;
        let (name, rest) = name.split_once(char::is_whitespace).unwrap_or((name, ""));
        Self::ALL
            .into_iter()
            .find(|command| command.slash_name().eq_ignore_ascii_case(name))
            .filter(|command| *command == Self::Fork || rest.is_empty())
    }

    /// What follows `/fork` in a draft that is one: the new thread's draft.
    #[must_use]
    pub fn fork_draft(draft: &str) -> &str {
        match Self::parse(draft) {
            Some(Self::Fork) => draft
                .trim()
                .split_once(char::is_whitespace)
                .map_or("", |(_, rest)| rest.trim()),
            _ => "",
        }
    }
}

/// One session entry of the chat menu. A disabled entry stays in the menu with its reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionActionView {
    pub command: SessionCommand,
    pub label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

/// Why a session ended, as a divider shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionDividerKind {
    Cleared,
    Restarted,
    Compacted,
    /// The thread moved to another agent.
    Switched,
    /// A fork by the agent itself: the whole context came along.
    Forked,
    /// A fork through the handoff: a shortened history came along.
    ForkedWithHistory,
    /// The conversation outgrew the model's context window.
    ContextFull,
    /// Edit from here took the conversation back.
    Rewound,
}

/// A line across the thread where a new agent session begins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionDividerView {
    pub kind: SessionDividerKind,
    /// "Context cleared", "Session restarted" or "Context compacted".
    pub label: String,
    /// What the compacted session was shrunk to: collapsed by default.
    pub summary: Option<String>,
}

/// The name a driver id is shown under in a divider; an id this build does not know shows as is.
#[must_use]
pub fn driver_label(id: &str) -> &str {
    match id {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "copilot" => "GitHub Copilot",
        "cursor" => "Cursor",
        "grok" => "Grok",
        "opencode" => "OpenCode",
        "antigravity" => "Antigravity",
        "cline" => "Cline",
        "local" => "Local models",
        "pi" => "Pi",
        "hermes" => "Hermes",
        "goose" => "Goose",
        "" => "the previous agent",
        other => other,
    }
}

impl SessionDividerView {
    /// The divider before `started`, the session that followed `ended` (which ended for `reason`).
    #[must_use]
    pub fn new(reason: AgentSessionEnd, ended: &AgentSession, started: &AgentSession) -> Self {
        let (kind, label) = match reason {
            AgentSessionEnd::Cleared => (SessionDividerKind::Cleared, "Context cleared".to_owned()),
            AgentSessionEnd::Restarted => (
                SessionDividerKind::Restarted,
                "Session restarted".to_owned(),
            ),
            AgentSessionEnd::Compacted => (
                SessionDividerKind::Compacted,
                "Context compacted".to_owned(),
            ),
            AgentSessionEnd::Switched => (
                SessionDividerKind::Switched,
                format!(
                    "Switched from {} to {}",
                    driver_label(&ended.driver),
                    driver_label(&started.driver)
                ),
            ),
            AgentSessionEnd::Forked => (
                SessionDividerKind::Forked,
                "Forked with the whole context".to_owned(),
            ),
            AgentSessionEnd::ForkedWithHistory => (
                SessionDividerKind::ForkedWithHistory,
                "Forked with a shortened history".to_owned(),
            ),
            AgentSessionEnd::ContextFull => (
                SessionDividerKind::ContextFull,
                "Context was full, so this continues in a fresh session".to_owned(),
            ),
            AgentSessionEnd::Rewound => (
                SessionDividerKind::Rewound,
                "Edited from here, so this continues in a new session".to_owned(),
            ),
        };
        Self {
            kind,
            label,
            summary: started
                .summary
                .clone()
                .filter(|_| kind == SessionDividerKind::Compacted),
        }
    }
}

/// Where the dividers of `sessions` go among the loaded turns `seqs` (oldest first, ascending):
/// one entry per turn, the divider to draw before it, and the divider to draw after the last turn
/// (a session begun after it, with no turn yet). When several sessions began between two turns the
/// latest is shown. A boundary before the first loaded turn shows only when it is right before it;
/// an earlier one belongs among turns not loaded yet.
#[must_use]
pub fn place_dividers(
    sessions: &[AgentSession],
    seqs: &[i64],
) -> (Vec<Option<SessionDividerView>>, Option<SessionDividerView>) {
    // The divider each later session brings: the reason the session before it ended. Edit from
    // here begins a session before turns it hid, so a boundary after a later session's is gone
    // with them.
    let boundaries: Vec<(i64, SessionDividerView)> = sessions
        .windows(2)
        .enumerate()
        .filter(|(at, pair)| {
            sessions[at + 2..]
                .iter()
                .all(|later| later.after_turn_seq >= pair[1].after_turn_seq)
        })
        .filter_map(|(_, pair)| {
            let reason = pair[0].end_reason?;
            Some((
                pair[1].after_turn_seq,
                SessionDividerView::new(reason, &pair[0], &pair[1]),
            ))
        })
        .collect();
    let latest_in = |low: i64, high: i64| {
        boundaries
            .iter()
            .filter(|(after, _)| *after >= low && *after < high)
            .max_by_key(|(after, _)| *after)
            .map(|(_, divider)| divider.clone())
    };
    let mut before = Vec::with_capacity(seqs.len());
    let mut previous: Option<i64> = None;
    for &seq in seqs {
        let low = previous.unwrap_or(seq - 1);
        before.push(latest_in(low, seq));
        previous = Some(seq);
    }
    let after = match seqs.last() {
        Some(&last) => latest_in(last, i64::MAX),
        None => boundaries.last().map(|(_, divider)| divider.clone()),
    };
    (before, after)
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ChatId, UnixMillis};

    use super::*;

    fn session(
        seq: i64,
        after_turn_seq: i64,
        end: Option<AgentSessionEnd>,
        summary: Option<&str>,
    ) -> AgentSession {
        AgentSession {
            chat_id: ChatId::new_v7(),
            seq,
            session_id: None,
            after_turn_seq,
            started_at: UnixMillis(0),
            ended_at: end.map(|_| UnixMillis(1)),
            end_reason: end,
            summary: summary.map(str::to_owned),
            compact_turn_seq: None,
            driver: String::new(),
        }
    }

    #[test]
    fn a_draft_is_a_command_only_when_it_is_exactly_one() {
        assert_eq!(
            SessionCommand::parse(" /Clear "),
            Some(SessionCommand::Clear)
        );
        assert_eq!(
            SessionCommand::parse("/compact"),
            Some(SessionCommand::Compact)
        );
        assert_eq!(SessionCommand::parse("/clear now"), None);
        assert_eq!(SessionCommand::parse("clear"), None);
        assert_eq!(SessionCommand::parse("/forked"), None);
        for (draft, rest) in [
            ("/fork", ""),
            (" /Fork  try it with X ", "try it with X"),
            ("/fork\nfirst\nsecond", "first\nsecond"),
        ] {
            assert_eq!(SessionCommand::parse(draft), Some(SessionCommand::Fork));
            assert_eq!(SessionCommand::fork_draft(draft), rest);
        }
        assert_eq!(SessionCommand::fork_draft("/clear"), "");
    }

    #[test]
    fn dividers_go_before_the_first_turn_of_each_later_session() {
        let sessions = [
            session(1, 0, Some(AgentSessionEnd::Cleared), None),
            session(2, 2, Some(AgentSessionEnd::Compacted), None),
            session(3, 3, None, Some("the gist")),
        ];
        let (before, after) = place_dividers(&sessions, &[1, 2, 3, 4]);
        let labels: Vec<_> = before
            .iter()
            .map(|d| d.as_ref().map(|d| d.label.as_str()))
            .collect();
        assert_eq!(
            labels,
            [
                None,
                None,
                Some("Context cleared"),
                Some("Context compacted")
            ]
        );
        assert_eq!(
            before[3].as_ref().and_then(|d| d.summary.as_deref()),
            Some("the gist")
        );
        assert_eq!(after, None);
    }

    #[test]
    fn a_session_with_no_turn_yet_is_drawn_after_the_last_and_the_latest_wins() {
        let sessions = [
            session(1, 0, Some(AgentSessionEnd::Cleared), None),
            session(2, 2, Some(AgentSessionEnd::Restarted), None),
            session(3, 2, None, None),
        ];
        let (before, after) = place_dividers(&sessions, &[1, 2]);
        assert_eq!(before, [None, None]);
        assert_eq!(after.map(|d| d.kind), Some(SessionDividerKind::Restarted));
        // Only the window from turn 5 is loaded: the boundary after turn 2 is not in it.
        let (before, after) = place_dividers(&sessions, &[5, 6]);
        assert_eq!(before, [None, None]);
        assert_eq!(after, None);
    }
}
