//! One terminal's view model: its status, the bytes the daemon has sent, and what the user can do
//! with it (type, resize, stop, restart).
//!
//! The model follows a terminal's output while it is *attached* (one terminal at a time, the one
//! in focus): the daemon's first item, a snapshot, replaces the buffer, `data` appends, and
//! `exited` records how the process ended. A snapshot after the first (attached again, or the client
//! fell behind) adds only the bytes the buffer lacks when it lines up with what is held, and
//! otherwise replaces the buffer, which the view reports as a new `epoch`.

use std::sync::{Arc, PoisonError};

use ot_client::{
    TerminalExit, TerminalId, TerminalKind, TerminalOutput, TerminalStatus, TerminalSummary,
};

use super::buffer::{SharedBuffer, TerminalBuffers};
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::dev_servers::preview_action;
use crate::effect::Effect;
use crate::route_toolbar::ToolbarActionView;

/// Whether the model is following the terminal's output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Attach {
    /// Not following: nothing asked, or the stream ended.
    Idle,
    /// Asked; the snapshot has not arrived.
    Attaching,
    /// The snapshot arrived: data follows.
    Attached,
    Failed,
}

/// How a terminal ended, in words.
#[must_use]
pub fn exit_label(exit: &TerminalExit) -> String {
    match exit {
        TerminalExit::Code(code) => format!("Exited with code {code}"),
        TerminalExit::Signal(signal) => format!("Ended by signal {signal}"),
    }
}

/// A terminal's short status word and tone: "Running", "Open" (a shell with nothing running in
/// it, `busy` false), "Done", "Failed (2)" or "Stopped".
#[must_use]
pub fn status_text(status: &TerminalStatus, busy: bool) -> (String, Tone) {
    match status {
        TerminalStatus::Running if busy => ("Running".to_owned(), Tone::Active),
        TerminalStatus::Running => ("Open".to_owned(), Tone::Neutral),
        TerminalStatus::Exited { exit } if exit.success() => ("Done".to_owned(), Tone::Success),
        TerminalStatus::Exited {
            exit: TerminalExit::Code(code),
        } => (format!("Failed ({code})"), Tone::Danger),
        TerminalStatus::Exited {
            exit: TerminalExit::Signal(_),
        } => ("Stopped".to_owned(), Tone::Warning),
    }
}

/// The status word of a terminal that was told to stop and has not ended yet (plan a80e5bd0).
pub const STOPPING_LABEL: &str = "Stopping…";

/// One terminal, ready to draw (the panel's focused tab).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalView {
    pub terminal_id: String,
    /// The action's name.
    pub title: String,
    /// The checkout it runs in.
    pub subtitle: Option<String>,
    /// The command line as it ran.
    pub command: String,
    pub cwd: String,
    pub running: bool,
    /// Something is running in it (plan a80e5bd0): a project action, or a shell with a foreground
    /// job. The dot pulses for it; an idle shell is `running` but not `busy`.
    pub busy: bool,
    /// A shell: it has no Stop button (closing its tab stops it) and its tab closes when it ends.
    pub is_shell: bool,
    /// Stop was asked and the exit has not arrived: input and Stop are off (plan a80e5bd0).
    pub stopping: bool,
    /// "Running", "Open", "Stopping…", "Done", "Failed (2)" or "Stopped".
    pub status_label: String,
    pub tone: Tone,
    /// "Exited with code 2"; none while it runs.
    pub exit_label: Option<String>,
    /// The exit code, when it exited with one.
    pub exit_code: Option<i32>,
    /// The snapshot has not arrived yet.
    pub loading: bool,
    /// Why the output cannot be followed.
    pub error: Option<String>,
    /// Where the buffer stands; read the bytes with `Controller::terminal_bytes(terminal_id,
    /// epoch, offset)`. `epoch` changes when a snapshot replaces the buffer: clear the terminal
    /// and draw it again from `start_offset`.
    pub epoch: u64,
    pub start_offset: u64,
    pub end_offset: u64,
    pub can_input: bool,
    pub input_disabled_reason: Option<String>,
    pub can_stop: bool,
    pub stop_disabled_reason: Option<String>,
    pub can_restart: bool,
    pub restart_disabled_reason: Option<String>,
    /// The daemon cannot be reached: what is shown may be out of date.
    pub stale: bool,
    /// The local URLs it printed (plan 01a27bad), as printed: the widget makes each a link that
    /// opens in the thread's Browser pane (`Intent::OpenInBrowserPane`).
    pub urls: Vec<String>,
    /// "Open": the preview URL of the action it runs, in the thread's Browser pane (plan 01a2bf50).
    /// None once the action failed or was stopped.
    pub preview: Option<ToolbarActionView>,
}

/// One terminal's model.
#[derive(Debug)]
pub struct TerminalViewModel {
    summary: TerminalSummary,
    buffer: SharedBuffer,
    buffers: Arc<TerminalBuffers>,
    attach: Attach,
    /// The attach this model accepts output for; an older stream's items are dropped.
    generation: u64,
    size: Option<(u16, u16)>,
    error: Option<String>,
    online: bool,
    /// Stop was clicked and the exit has not arrived (plan a80e5bd0).
    stopping: bool,
}

impl TerminalViewModel {
    pub(crate) fn new(summary: TerminalSummary, buffers: &Arc<TerminalBuffers>) -> Self {
        Self {
            buffer: buffers.open(&summary.id.0),
            buffers: Arc::clone(buffers),
            summary,
            attach: Attach::Idle,
            generation: 0,
            size: None,
            error: None,
            online: false,
            stopping: false,
        }
    }

    #[must_use]
    pub const fn summary(&self) -> &TerminalSummary {
        &self.summary
    }

    #[must_use]
    pub fn id(&self) -> &TerminalId {
        &self.summary.id
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        self.summary.status == TerminalStatus::Running
    }

    /// A shell rather than a project action's command.
    #[must_use]
    pub fn is_shell(&self) -> bool {
        self.summary.kind == TerminalKind::Shell
    }

    /// Stop was asked and the process has not ended yet.
    #[must_use]
    pub const fn is_stopping(&self) -> bool {
        self.stopping
    }

    /// Why Stop is off now (the process ended, a stop is on its way, the daemon is away); `None`
    /// when it can be pressed. The properties column's dev-server rows use it too.
    #[must_use]
    pub fn stop_disabled_reason(&self) -> Option<String> {
        self.off_reason(
            self.is_running(),
            (!self.online).then(|| OFFLINE_REASON.to_owned()),
        )
    }

    /// The status word and tone as drawn: "Stopping…" while a stop is pending.
    #[must_use]
    pub fn status(&self) -> (String, Tone) {
        if self.stopping && self.is_running() {
            (STOPPING_LABEL.to_owned(), Tone::Warning)
        } else {
            status_text(&self.summary.status, self.summary.busy)
        }
    }

    /// Running with something in it (see [`TerminalView::busy`]).
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.is_running() && self.summary.busy
    }

    /// The daemon says it became busy or idle (a `busy` event).
    pub(crate) fn set_title(&mut self, title: String, program: Option<String>) {
        self.summary.title = title;
        self.summary.program = program;
    }

    pub(crate) fn set_urls(&mut self, urls: Vec<String>) {
        self.summary.urls = urls;
    }

    pub(crate) const fn set_busy(&mut self, busy: bool) {
        self.summary.busy = busy;
    }

    #[must_use]
    pub const fn is_attached(&self) -> bool {
        matches!(self.attach, Attach::Attaching | Attach::Attached)
    }

    /// The generation of the attach in progress; 0 when there is none.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) const fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    /// The daemon's newest word on this terminal (a list entry or an event).
    pub(crate) fn set_summary(&mut self, summary: TerminalSummary) {
        if summary.status != TerminalStatus::Running {
            self.stopping = false;
        }
        // An answer read before the preview answered may arrive after the event that says so.
        let ready = self.summary.preview_ready;
        self.summary = summary;
        self.summary.preview_ready |= ready;
    }

    pub(crate) const fn set_preview_ready(&mut self, ready: bool) {
        self.summary.preview_ready = ready;
    }

    /// Stop was refused: the terminal runs on, so input and Stop come back.
    pub(crate) const fn stop_failed(&mut self) {
        self.stopping = false;
    }

    /// It ended (an `exited` event, or the output stream's last item).
    pub(crate) fn set_exit(&mut self, exit: TerminalExit) {
        self.summary.status = TerminalStatus::Exited { exit };
        self.summary.busy = false;
        // The daemon drops an ended terminal's URLs: nothing serves them any more.
        self.summary.urls.clear();
        self.stopping = false;
    }

    /// Follow the output as attach number `generation`.
    pub(crate) fn attach(&mut self, generation: u64) -> Vec<Effect> {
        self.generation = generation;
        self.attach = Attach::Attaching;
        self.error = None;
        let from = {
            let buffer = self.lock();
            buffer.printed().filter(|_| !buffer.is_empty())
        };
        vec![Effect::SubscribeTerminalOutput {
            terminal_id: self.summary.id.clone(),
            generation,
            from,
        }]
    }

    /// Stop following. The bytes stay, so the tab shows at once when it is attached again.
    pub(crate) fn detach(&mut self) {
        self.generation = 0;
        self.attach = Attach::Idle;
    }

    /// One item of the output stream. Returns whether the model changed.
    pub(crate) fn output(&mut self, generation: u64, item: TerminalOutput) -> bool {
        if generation != self.generation {
            return false;
        }
        match item {
            TerminalOutput::Snapshot {
                data,
                start,
                end,
                replace,
            } => {
                {
                    let mut buffer = self.lock();
                    if replace {
                        // The terminal was cleared: its `end` may be exactly what the buffer has
                        // seen, which alone would keep the old bytes.
                        buffer.cleared(start, end, &data.0);
                    } else {
                        buffer.snapshot(start, end, &data.0);
                    }
                }
                self.attach = Attach::Attached;
                self.error = None;
            }
            TerminalOutput::Data { data } => self.lock().append(&data.0),
            TerminalOutput::Exited { exit } => self.set_exit(exit),
        }
        true
    }

    /// Following failed: the stream could not start.
    pub(crate) fn output_failed(&mut self, generation: u64, failure: &ClientFailure) {
        if generation == self.generation {
            self.attach = Attach::Failed;
            self.error = failure.display();
        }
    }

    /// The stream closed (after `exited`, or the daemon went away, or it dropped a client that
    /// fell behind). Returns whether to follow again: the stream had attached and the terminal
    /// still runs, so the close was not the end of its output. Needing a snapshot before the
    /// next close counts keeps a stream that closes at once from looping.
    pub(crate) fn output_ended(&mut self, generation: u64) -> bool {
        if generation != self.generation || self.attach == Attach::Failed {
            return false;
        }
        let resume = self.attach == Attach::Attached && self.is_running() && !self.stopping;
        self.attach = Attach::Idle;
        resume
    }

    pub(crate) fn input(&self, data: Vec<u8>) -> Vec<Effect> {
        if data.is_empty() || !self.is_running() || self.stopping || !self.online {
            return Vec::new();
        }
        vec![Effect::TerminalInput {
            terminal_id: self.summary.id.clone(),
            data,
        }]
    }

    /// ⌘K: ask the daemon to clear the terminal. Nothing changes here until the cleared screen
    /// arrives on the output stream, so every widget showing it (other tabs, other windows) draws
    /// the same thing. An exited terminal has nothing to clear.
    pub(crate) fn clear(&self) -> Vec<Effect> {
        if !self.is_running() || !self.online {
            return Vec::new();
        }
        vec![Effect::ClearTerminal {
            terminal_id: self.summary.id.clone(),
        }]
    }

    /// The UI's terminal grid changed size: tell the daemon once per size.
    pub(crate) fn resize(&mut self, rows: u16, cols: u16) -> Vec<Effect> {
        if rows == 0 || cols == 0 || !self.is_running() || !self.online {
            return Vec::new();
        }
        if self.size == Some((rows, cols)) {
            return Vec::new();
        }
        self.size = Some((rows, cols));
        vec![Effect::ResizeTerminal {
            terminal_id: self.summary.id.clone(),
            rows,
            cols,
        }]
    }

    /// The user is using this client's grid now (plan 01a2bf4e, decision 11): send its size even
    /// when it is the one sent last, since another client may have set its own in between.
    pub(crate) fn claim_size(&mut self, rows: u16, cols: u16) -> Vec<Effect> {
        self.forget_size();
        self.resize(rows, cols)
    }

    /// Forget the size sent, so the next resize is sent again (a new connection).
    pub(crate) const fn forget_size(&mut self) {
        self.size = None;
    }

    /// Mark the terminal stopping at once, before the daemon answers (plan a80e5bd0).
    pub(crate) fn stop(&mut self) -> Vec<Effect> {
        if !self.is_running() || self.stopping || !self.online {
            return Vec::new();
        }
        self.stopping = true;
        vec![Effect::StopTerminal {
            terminal_id: self.summary.id.clone(),
        }]
    }

    pub(crate) fn restart(&self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        vec![Effect::RestartTerminal {
            terminal_id: self.summary.id.clone(),
        }]
    }

    /// Where the buffer stands, `(epoch, end offset)`: it moves whenever output arrives.
    pub(crate) fn mark(&self) -> (u64, u64) {
        let buffer = self.lock();
        (buffer.epoch(), buffer.end())
    }

    /// Drop the shared bytes: the terminal is gone.
    pub(crate) fn close(&self) {
        self.buffers.close(&self.summary.id.0);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, super::buffer::ByteBuffer> {
        self.buffer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Why input or Stop is off: the process ended, a stop is pending, or the daemon is away.
    fn off_reason(&self, running: bool, offline: Option<String>) -> Option<String> {
        if !running {
            Some("The process has ended".to_owned())
        } else if self.stopping {
            Some(STOPPING_LABEL.to_owned())
        } else {
            offline
        }
    }

    /// The model as drawn. `title` and `subtitle` name the action and the checkout.
    #[must_use]
    pub fn view(&self, title: &str, subtitle: Option<&str>) -> TerminalView {
        let (status_label, tone) = self.status();
        let exit = match &self.summary.status {
            TerminalStatus::Running => None,
            TerminalStatus::Exited { exit } => Some(exit),
        };
        let running = self.is_running();
        let offline = (!self.online).then(|| OFFLINE_REASON.to_owned());
        let (epoch, start_offset, end_offset) = {
            let buffer = self.lock();
            (buffer.epoch(), buffer.start(), buffer.end())
        };
        TerminalView {
            terminal_id: self.summary.id.to_string(),
            title: title.to_owned(),
            subtitle: subtitle.map(str::to_owned),
            command: self.summary.command.clone(),
            cwd: self.summary.cwd.clone(),
            running,
            busy: self.is_busy(),
            is_shell: self.is_shell(),
            stopping: self.stopping && running,
            status_label,
            tone,
            exit_label: exit.map(exit_label),
            exit_code: match exit {
                Some(TerminalExit::Code(code)) => Some(*code),
                _ => None,
            },
            loading: self.attach == Attach::Attaching,
            error: self.error.clone(),
            epoch,
            start_offset,
            end_offset,
            can_input: running && !self.stopping && self.online,
            input_disabled_reason: self.off_reason(running, offline.clone()),
            can_stop: running && !self.stopping && self.online,
            stop_disabled_reason: self.off_reason(running, offline.clone()),
            can_restart: self.online,
            restart_disabled_reason: offline,
            stale: !self.online,
            urls: self.summary.urls.clone(),
            preview: preview_action(&self.summary),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_terminal_is_open_until_something_runs_in_it() {
        assert_eq!(
            status_text(&TerminalStatus::Running, true),
            ("Running".to_owned(), Tone::Active)
        );
        assert_eq!(
            status_text(&TerminalStatus::Running, false),
            ("Open".to_owned(), Tone::Neutral)
        );
    }

    #[test]
    fn an_exited_terminal_ignores_busy() {
        let done = TerminalStatus::Exited {
            exit: TerminalExit::Code(0),
        };
        assert_eq!(status_text(&done, true), ("Done".to_owned(), Tone::Success));
        let failed = TerminalStatus::Exited {
            exit: TerminalExit::Code(2),
        };
        assert_eq!(
            status_text(&failed, false),
            ("Failed (2)".to_owned(), Tone::Danger)
        );
    }

    fn running() -> TerminalViewModel {
        let summary = TerminalSummary {
            id: TerminalId("t1".to_owned()),
            kind: TerminalKind::Shell,
            title: "zsh".to_owned(),
            action_id: None,
            checkout_id: None,
            chat_id: None,
            command: String::new(),
            cwd: "/".to_owned(),
            started_at: ot_api::domain::UnixMillis::now(),
            status: TerminalStatus::Running,
            busy: false,
            program: None,
            urls: Vec::new(),
            preview_url: None,
            preview_ready: false,
        };
        TerminalViewModel::new(summary, &TerminalBuffers::new())
    }

    fn snapshot() -> TerminalOutput {
        TerminalOutput::Snapshot {
            data: ot_api::Base64Bytes(b"$ ".to_vec()),
            start: None,
            end: Some(2),
            replace: false,
        }
    }

    #[test]
    fn a_stream_that_closes_while_the_terminal_runs_is_followed_again() {
        let mut model = running();
        model.attach(1);
        model.output(1, snapshot());
        assert!(model.output_ended(1));
        assert!(!model.is_attached());
    }

    #[test]
    fn a_stream_that_closes_before_its_snapshot_or_after_the_exit_is_not() {
        let mut model = running();
        model.attach(1);
        assert!(!model.output_ended(1), "closed before it attached");

        model.attach(2);
        model.output(2, snapshot());
        model.output(
            2,
            TerminalOutput::Exited {
                exit: TerminalExit::Code(0),
            },
        );
        assert!(!model.output_ended(2), "closed after the exit");

        assert!(!model.output_ended(1), "an older stream");
    }
}
