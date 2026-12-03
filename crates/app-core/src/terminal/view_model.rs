//! One terminal's view model: its status, the bytes the daemon has sent, and what the user can do
//! with it (type, resize, stop, restart).
//!
//! The model follows a terminal's output while it is *attached* (one terminal at a time, the one
//! in focus): the daemon's first item, a snapshot, replaces the buffer, `data` appends, and
//! `exited` records how the process ended. A snapshot after the first (the client fell behind)
//! replaces the buffer again, which the view reports as a new `epoch`.

use std::sync::{Arc, PoisonError};

use ot_client::{TerminalExit, TerminalId, TerminalOutput, TerminalStatus, TerminalSummary};

use super::buffer::{SharedBuffer, TerminalBuffers};
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;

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

/// A terminal's short status word and tone: "Running", "Done", "Failed (2)" or "Stopped".
#[must_use]
pub fn status_text(status: &TerminalStatus) -> (String, Tone) {
    match status {
        TerminalStatus::Running => ("Running".to_owned(), Tone::Active),
        TerminalStatus::Exited { exit } if exit.success() => ("Done".to_owned(), Tone::Success),
        TerminalStatus::Exited {
            exit: TerminalExit::Code(code),
        } => (format!("Failed ({code})"), Tone::Danger),
        TerminalStatus::Exited {
            exit: TerminalExit::Signal(_),
        } => ("Stopped".to_owned(), Tone::Warning),
    }
}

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
    /// "Running", "Done", "Failed (2)" or "Stopped".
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
        self.summary = summary;
    }

    /// It ended (an `exited` event, or the output stream's last item).
    pub(crate) fn set_exit(&mut self, exit: TerminalExit) {
        self.summary.status = TerminalStatus::Exited { exit };
    }

    /// Follow the output as attach number `generation`.
    pub(crate) fn attach(&mut self, generation: u64) -> Vec<Effect> {
        self.generation = generation;
        self.attach = Attach::Attaching;
        self.error = None;
        vec![Effect::SubscribeTerminalOutput {
            terminal_id: self.summary.id.clone(),
            generation,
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
            TerminalOutput::Snapshot { data } => {
                self.lock().replace(&data.0);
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

    /// The stream closed (after `exited`, or the daemon went away).
    pub(crate) fn output_ended(&mut self, generation: u64) {
        if generation == self.generation && self.attach != Attach::Failed {
            self.attach = Attach::Idle;
        }
    }

    pub(crate) fn input(&self, data: Vec<u8>) -> Vec<Effect> {
        if data.is_empty() || !self.is_running() || !self.online {
            return Vec::new();
        }
        vec![Effect::TerminalInput {
            terminal_id: self.summary.id.clone(),
            data,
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

    /// Forget the size sent, so the next resize is sent again (a new connection).
    pub(crate) const fn forget_size(&mut self) {
        self.size = None;
    }

    pub(crate) fn stop(&self) -> Vec<Effect> {
        if !self.is_running() || !self.online {
            return Vec::new();
        }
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

    /// Drop the shared bytes: the terminal is gone.
    pub(crate) fn close(&self) {
        self.buffers.close(&self.summary.id.0);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, super::buffer::ByteBuffer> {
        self.buffer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The model as drawn. `title` and `subtitle` name the action and the checkout.
    #[must_use]
    pub fn view(&self, title: &str, subtitle: Option<&str>) -> TerminalView {
        let (status_label, tone) = status_text(&self.summary.status);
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
            can_input: running && self.online,
            input_disabled_reason: if running {
                offline.clone()
            } else {
                Some("The process has ended".to_owned())
            },
            can_stop: running && self.online,
            stop_disabled_reason: if running {
                offline.clone()
            } else {
                Some("The process has ended".to_owned())
            },
            can_restart: self.online,
            restart_disabled_reason: offline,
            stale: !self.online,
        }
    }
}
