//! Project actions' terminals (plan 69db36ec) and shell terminals (plan 74423800): the wire types
//! of `actions.run` and `terminals.*`.
//!
//! A terminal is a command, or an interactive login shell, under a pseudo-terminal that the daemon
//! owns, so it survives a client closing. Bytes (output and input) travel as base64 strings ([`Base64Bytes`]).

use ot_domain::{BrowserTabId, ChatId, CheckoutId, ProjectActionId, UnixMillis};
use serde::{Deserialize, Serialize};

use crate::Base64Bytes;

/// The identity of a terminal (a UUID string the daemon makes).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TerminalId(pub String);

impl std::fmt::Display for TerminalId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The variable that holds a terminal's id in the environment of what it runs.
pub const TERMINAL_ID_ENV: &str = "OT_TERMINAL_ID";

/// How a terminal's process ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum TerminalExit {
    /// It exited with this code.
    Code(i32),
    /// A signal ended it, named as the OS names it ("Terminated", "Killed").
    Signal(String),
}

impl TerminalExit {
    /// Whether it exited with code 0.
    #[must_use]
    pub fn success(&self) -> bool {
        *self == Self::Code(0)
    }
}

/// Whether a terminal's process is still alive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum TerminalStatus {
    Running,
    Exited { exit: TerminalExit },
}

/// What a terminal runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalKind {
    /// A project action's command (`actions.run`).
    #[default]
    Action,
    /// The user's interactive login shell (`terminals.open`).
    Shell,
}

/// The most shell terminals that may run at once; `terminals.open` refuses one more.
pub const MAX_RUNNING_SHELLS: usize = 10;

/// A terminal as listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSummary {
    pub id: TerminalId,
    /// What it runs.
    #[serde(default)]
    pub kind: TerminalKind,
    /// The tab's title. What the program sets (OSC 0 or 2) while it holds one; otherwise what it
    /// started with: the action's name, or `<shell> · <folder>` for a shell (`zsh · apex`). It
    /// follows the program, overriding plan 74423800's decision that it is fixed at open.
    #[serde(default)]
    pub title: String,
    /// The program in the foreground of a shell (`vim`, `cargo`); null for an action, an idle
    /// shell, or an ended terminal.
    #[serde(default)]
    pub program: Option<String>,
    /// The action it runs; null for a shell.
    pub action_id: Option<ProjectActionId>,
    /// The checkout it runs in; null for a shell opened in the home folder.
    pub checkout_id: Option<CheckoutId>,
    /// The thread it was started from (plan 01a2bf4e), kept through a restart; null when it was
    /// started outside a thread. The thread may have been deleted since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<ChatId>,
    /// The command line as it ran (the action's command when it started), or the shell's path.
    pub command: String,
    /// The working directory (the checkout's path, or the home folder).
    pub cwd: String,
    pub started_at: UnixMillis,
    pub status: TerminalStatus,
    /// Something is running (plan a80e5bd0): a project action while it runs, a shell only while a
    /// foreground job other than the shell holds it. The UIs pulse a dot for it; an idle shell is
    /// "Open". Always false once it exited.
    #[serde(default)]
    pub busy: bool,
    /// The local URLs it printed while running (plan 01a27bad): a dev server's
    /// `http://localhost:5173/`, as printed (`0.0.0.0` included), oldest first, at most
    /// [`MAX_TERMINAL_URLS`]. Found on its parsed screen, plain text and OSC 8 links alike; kept
    /// after they scroll away, and empty once it exited.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub urls: Vec<String>,
    /// Where the action it runs says it is served (plan 01a2bf50): the action's `previewUrl` when
    /// it started; null for a shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_url: Option<String>,
    /// `preview_url` answered after `actions.run`, for an action with `openPreview`: the app that
    /// ran it opens the page. A URL that is not on this machine counts as answering at once. Never
    /// true for an action without `openPreview`, or one only run by a settling thread.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preview_ready: bool,
}

/// How long `actions.run` waits for an `openPreview` action's preview URL to answer.
pub const PREVIEW_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// The most local URLs a terminal lists ([`TerminalSummary::urls`]).
pub const MAX_TERMINAL_URLS: usize = 8;

/// The answer to `terminals.foreground`: whether closing the terminal would kill a job the user
/// started, so a UI asks first (plan 01a2445b).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalForeground {
    /// A job other than the shell holds a running shell's foreground. False for an action, an
    /// exited terminal, an idle shell, or a job in [`TERMINAL_FOREGROUND_IGNORED`]. True when a
    /// running shell's foreground can't be read: when in doubt, ask.
    pub busy: bool,
    /// The job's executable name (`vim`, `cargo`) when busy and known; null otherwise.
    pub process: Option<String>,
}

/// Foreground jobs a shell closes over without asking, like Terminal.app's default list: they
/// outlive the terminal on their own.
pub const TERMINAL_FOREGROUND_IGNORED: &[&str] = &["tmux", "screen"];

/// One match of `terminals.search`.
///
/// Lines count from the top of the history the daemon keeps for the terminal: `0` is the oldest
/// line still held and `totalLines - 1` the last screen row, so a line number stays valid while
/// nothing scrolls out of the history. Columns are cells counted from `0` at the left; a wide
/// character covers two. `endCol` is inclusive. A match across a soft-wrapped break starts on one
/// row and ends on a later one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSearchMatch {
    pub start_line: u32,
    pub start_col: u16,
    pub end_line: u32,
    pub end_col: u16,
    /// The matched text (the rows of a wrapped match joined with no newline).
    pub text: String,
    /// The whole row the match starts on, trailing blanks trimmed.
    pub line_text: String,
}

/// The answer to `terminals.search`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSearchResult {
    /// In reading order, at most the cap asked for (and [`TERMINAL_SEARCH_MAX_MATCHES`]).
    pub matches: Vec<TerminalSearchMatch>,
    /// More matches exist beyond the cap. The cap keeps the newest (those nearest the bottom);
    /// `matches` is in reading order either way.
    pub truncated: bool,
    /// Lines searched: the kept history plus the screen. The last line is `totalLines - 1`.
    pub total_lines: u32,
}

/// The answer to `terminals.readScreen`: a terminal's text as plain characters.
///
/// No escape codes, trailing blanks trimmed from every row, a wide character once. Rows stay rows:
/// a line the program soft-wrapped at the right edge is not joined to the next, but `wrapped[i]`
/// is true when `lines[i]` continues on `lines[i + 1]` (join them with no separator to rejoin it).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalScreenText {
    /// The history lines asked for (oldest first), then every visible row top to bottom.
    pub lines: Vec<String>,
    /// Parallel to `lines`: the line was soft-wrapped and the next one continues it.
    pub wrapped: Vec<bool>,
    /// The screen's height in rows; the last `rows` entries of `lines` are the visible ones.
    pub rows: u16,
    /// The screen's width in columns.
    pub cols: u16,
    /// The cursor's row on the screen, `0` at the top: `lines[scrollbackLines + cursorRow]`.
    pub cursor_row: u16,
    /// The cursor's cell column, `0` at the left.
    pub cursor_col: u16,
    /// How many of the leading `lines` are history: the number asked for, capped at what is kept.
    pub scrollback_lines: u32,
    /// An alternate-screen program (vim, htop) is showing: `lines` is its screen alone, and it
    /// has no history.
    pub alt_screen: bool,
}

impl TerminalScreenText {
    /// The lines as one text, a newline between rows and none after the last. Blank rows at the
    /// end (the unused bottom of the screen) are dropped; rows stay rows, so a wrapped line is
    /// not rejoined.
    #[must_use]
    pub fn text(&self) -> String {
        let end = self
            .lines
            .iter()
            .rposition(|line| !line.is_empty())
            .map_or(0, |last| last + 1);
        self.lines[..end].join("\n")
    }
}

/// The most history lines `terminals.readScreen` returns above the screen.
pub const TERMINAL_READ_MAX_SCROLLBACK: u32 = 10_000;

/// The most matches `terminals.search` returns, and its default.
pub const TERMINAL_SEARCH_MAX_MATCHES: u32 = 1_000;

/// One item of `terminals.subscribeOutput`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TerminalOutput {
    /// The terminal so far. Always the first item, and it arrives again if the client fell behind.
    ///
    /// A daemon that parses its terminals (plan 01a2445b) sends `end` and no `start`: `data` is the
    /// screen and its history rendered as output that rebuilds them in a fresh terminal, and `end`
    /// is how many bytes the terminal had printed, so the first `Data` after it is the byte at
    /// offset `end`. A client that already drew exactly up to `end` keeps what it drew; any other
    /// replaces it with `data`.
    ///
    /// An older daemon sends its raw scrollback with `start`, the offset of `data[0]` in everything
    /// the terminal printed (plan a80e5bd0): a client that holds the bytes before
    /// `start + data.len()` adds only the rest and otherwise replaces what it holds. Neither: replace.
    ///
    /// `replace` set (plan 01a2599d): the terminal was cleared (`terminals.clear`) and `data` is the
    /// cleared screen, rendered. The client replaces what it holds whatever `end` says: a clear
    /// prints nothing, so `end` is often exactly what the client has drawn. It is a field, not a
    /// variant of its own, so an older client, which ignores it, keeps its stream and its drawing.
    Snapshot {
        data: Base64Bytes,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        replace: bool,
    },
    /// Raw bytes after the snapshot, in order.
    Data { data: Base64Bytes },
    /// The process ended. The last item; the stream closes after it.
    Exited { exit: TerminalExit },
}

/// One item of `terminals.subscribe`: a terminal started, ended, was dismissed, flipped between
/// busy and idle, changed its title or foreground program, printed a new local URL, its preview
/// answered, or its command opened a page. Starts from now:
/// `terminals.list` first, then subscribe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TerminalEvent {
    /// A terminal started (a run, an open, or a restart).
    Started { terminal: TerminalSummary },
    /// Its process ended; it stays listed until dismissed or replaced.
    Exited { id: TerminalId, exit: TerminalExit },
    /// It was stopped and removed, a new run replaced it, or its shell exited with status 0.
    Dismissed { id: TerminalId },
    /// A running terminal became busy or idle (plan a80e5bd0); sent only when it flips.
    Busy { id: TerminalId, busy: bool },
    /// Its title or foreground program changed; sent only then, with both as they now are. The
    /// title is the program's own, or the one the terminal started with when it sets none.
    Retitled {
        id: TerminalId,
        title: String,
        program: Option<String>,
    },
    /// The local URLs it printed changed ([`TerminalSummary::urls`]); sent only then, with all of
    /// them. An exit clears them without this event.
    Urls { id: TerminalId, urls: Vec<String> },
    /// Whether its preview URL answers ([`TerminalSummary::preview_ready`]): sent once after
    /// `actions.run`, with `ready` false when it did not within [`PREVIEW_WAIT`].
    Preview { id: TerminalId, ready: bool },
    /// A command in it opened a page (`terminals.openUrl`), which is now a tab of the terminal's
    /// thread, selected. The tab is kept whether or not a client sees this. Each client draws it
    /// with the engine its address calls for, a page on this machine natively.
    OpenedUrl {
        id: TerminalId,
        chat_id: ChatId,
        tab_id: BrowserTabId,
        url: String,
    },
}

/// The answer to `terminals.openUrl`: where the page goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "target",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TerminalUrlTarget {
    /// It is open, in this tab of the terminal's thread.
    Thread {
        chat_id: ChatId,
        tab_id: BrowserTabId,
    },
    /// Nothing was opened: the caller opens it in the computer's own browser.
    Computer,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_opened_page_goes_over_the_wire_in_camel_case() -> Result<(), serde_json::Error> {
        let (chat_id, tab_id) = (ChatId::new_v7(), BrowserTabId::new_v7());
        let event = TerminalEvent::OpenedUrl {
            id: TerminalId("t".to_owned()),
            chat_id,
            tab_id,
            url: "https://a.example/".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(&event)?,
            serde_json::json!({
                "type": "openedUrl", "id": "t", "chatId": chat_id, "tabId": tab_id,
                "url": "https://a.example/",
            })
        );
        let target = TerminalUrlTarget::Thread { chat_id, tab_id };
        assert_eq!(
            serde_json::to_value(target)?,
            serde_json::json!({ "target": "thread", "chatId": chat_id, "tabId": tab_id })
        );
        Ok(())
    }

    #[test]
    fn the_screen_text_drops_the_blank_bottom_but_keeps_blank_rows_between() {
        let screen = TerminalScreenText {
            lines: ["$ ls", "", "a  b", "", ""].map(str::to_owned).to_vec(),
            ..TerminalScreenText::default()
        };
        assert_eq!(screen.text(), "$ ls\n\na  b");
        assert_eq!(TerminalScreenText::default().text(), "");
    }
}
