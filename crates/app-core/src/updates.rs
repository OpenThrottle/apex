//! Settings › Updates (OT plan 01a2a1c2): the versions, the release track, "Check automatically",
//! Check now and the update card (notes, progress, Install and restart).
//!
//! otd owns the updater (`updates.*`); this follows its status stream and sends the user's
//! choices. Two things reach past the page: the tray's "Update available" line (the app reads
//! [`Updates::available`]) and an OS notification when an update becomes Ready, once per version.
//! The "Updated to <version>" toast is decided here too: a status whose running version differs
//! from the one this device last saw means an update was installed.

use std::collections::BTreeSet;

use ot_client::domain::{AgentStatus, AgentUpdateResult, SettingKey};
use ot_client::version::InstallMethod;
use ot_client::{UpdateState, UpdateStatus};
use ot_markdown::Document;
use serde::{Deserialize, Serialize};

use crate::automation_worktrees::format_bytes;
use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::toasts::Toast;
use crate::update_everything::{
    MachineProgress, agent_failure, agent_needs_update, cannot_install,
};

/// The row of this machine's own app, otd and command-line tools.
const THIS: &str = "this";

/// What is remembered across a restart, which installing this machine's update causes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdatesPrefs {
    /// Linked machines the track has not reached yet.
    pub track_pending: Vec<String>,
    /// What failed in the last "Update everything", to show and retry.
    pub failures: Vec<SavedFailure>,
}

/// One failed row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFailure {
    pub key: String,
    pub label: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RowState {
    Waiting,
    Working { detail: String, percent: Option<u8> },
    Done(String),
    Failed(String),
}

#[derive(Clone, Debug)]
struct Row {
    /// `this`, `agent:<driver>` or `machine:<name>`.
    key: String,
    label: String,
    state: RowState,
}

impl Row {
    fn finished(&self) -> bool {
        matches!(self.state, RowState::Done(_) | RowState::Failed(_))
    }

    fn working(detail: &str) -> RowState {
        RowState::Working {
            detail: detail.to_owned(),
            percent: None,
        }
    }
}

/// What can happen to the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The page was opened: read the status.
    Opened,
    /// The daemon connected: follow its updater.
    Connected,
    /// "Check now".
    CheckNow,
    /// The track picker: `stable` or `nightly`.
    SetTrack(String),
    /// "Check automatically".
    SetCheckAutomatically(bool),
    /// "Install and restart".
    Install,
    /// The copy button next to a package manager's command.
    CopyCommand,
    /// The updater's status, from the stream or an answer.
    Status(UpdateStatus),
    /// The stream ended: the daemon went away, or restarted to install.
    StreamEnded,
    /// A check, an install or a setting write was refused.
    Failed(ClientFailure),
    /// "Update everything".
    UpdateEverything,
    /// Retry one row, by its key.
    Retry(String),
    /// What there is to update.
    Planned {
        agents: Result<Vec<AgentStatus>, ClientFailure>,
        machines: Result<Vec<String>, ClientFailure>,
    },
    AgentDone {
        driver: String,
        result: Result<AgentUpdateResult, ClientFailure>,
    },
    MachineProgress {
        name: String,
        progress: MachineProgress,
    },
    /// Whether the track reached a linked machine.
    TrackPushed { name: String, reached: bool },
    /// The check "Update everything" made for this machine.
    LocalChecked(Result<UpdateStatus, ClientFailure>),
}

/// What the update card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateCardView {
    /// "Version 1.2.3 is available", "Downloading 1.2.3", "1.2.3 is ready to install" …
    pub headline: String,
    /// The release notes, rendered.
    pub notes: Option<Document>,
    /// Download progress, 0 to 100.
    pub progress: Option<u8>,
    /// The line under the headline: bytes received, or the install step.
    pub detail: Option<String>,
    /// "Install and restart", when the update is downloaded and apex can install it.
    pub can_install: bool,
    pub install_label: String,
    /// A package manager owns this install: its name and the command that updates it.
    pub managed_by: Option<String>,
    pub command: Option<String>,
    /// The state is a failure.
    pub failed: bool,
}

/// One line of "Update everything".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateRowView {
    /// What [`Event::Retry`] takes.
    pub key: String,
    pub label: String,
    /// Where it is, or why it failed.
    pub detail: String,
    pub progress: Option<u8>,
    pub busy: bool,
    pub failed: bool,
    pub can_retry: bool,
}

/// The page, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdatesView {
    /// The app's own version.
    pub app_version: String,
    /// The daemon's version, once known.
    pub daemon_version: Option<String>,
    /// Both are the same, so no "restart" hint is wanted.
    pub track: String,
    /// "Stable" / "Nightly" with a line on each, in the order shown.
    pub tracks: Vec<TrackView>,
    pub check_automatically: bool,
    pub checking: bool,
    pub check_label: String,
    /// "Last checked just now", "Up to date".
    pub status_line: Option<String>,
    pub card: Option<UpdateCardView>,
    /// Controls can be used: online and not installing.
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
    /// How this copy was installed ("DMG", "Homebrew" …).
    pub install_method: Option<String>,
    /// "Update everything" can be pressed.
    pub can_update_everything: bool,
    pub update_everything_label: String,
    /// This machine, each agent CLI and each linked machine.
    pub rows: Vec<UpdateRowView>,
    /// Linked machines that get the track when they next answer.
    pub track_note: Option<String>,
}

/// One track in the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackView {
    pub id: String,
    pub label: String,
    pub description: String,
    pub selected: bool,
}

/// The page's model.
#[derive(Debug, Default)]
pub struct Updates {
    online: bool,
    status: Option<UpdateStatus>,
    /// A check is on its way.
    checking: bool,
    error: Option<String>,
    /// The version an OS notification was already posted for.
    notified: Option<String>,
    /// The running version this device last saw, from its prefs.
    known_version: Option<String>,
    /// A version to remember in the prefs; taken by the app.
    save_version: Option<String>,
    rows: Vec<Row>,
    /// "Update everything" is reading what there is to update.
    planning: bool,
    /// The version this machine is installing for "Update everything".
    installing: Option<String>,
    track_pending: BTreeSet<String>,
    /// Send the pending track with the next status.
    retry_track: bool,
    /// The prefs were read.
    restored: bool,
}

impl Updates {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.checking = false;
            self.planning = false;
        }
    }

    /// What the prefs held when this app started; later calls change nothing.
    pub(crate) fn restore(&mut self, prefs: &UpdatesPrefs) {
        if std::mem::replace(&mut self.restored, true) {
            return;
        }
        self.track_pending
            .extend(prefs.track_pending.iter().cloned());
        if self.rows.is_empty() {
            self.rows = prefs
                .failures
                .iter()
                .map(|failure| Row {
                    key: failure.key.clone(),
                    label: failure.label.clone(),
                    state: RowState::Failed(failure.reason.clone()),
                })
                .collect();
        }
    }

    /// What to remember now.
    pub(crate) fn prefs(&self) -> Option<UpdatesPrefs> {
        self.restored.then(|| UpdatesPrefs {
            track_pending: self.track_pending.iter().cloned().collect(),
            failures: self
                .rows
                .iter()
                .filter_map(|row| match &row.state {
                    RowState::Failed(reason) => Some(SavedFailure {
                        key: row.key.clone(),
                        label: row.label.clone(),
                        reason: reason.clone(),
                    }),
                    _ => None,
                })
                .collect(),
        })
    }

    /// What the prefs hold: the running version last time.
    pub(crate) fn set_known_version(&mut self, version: Option<String>) {
        self.known_version = version;
    }

    pub(crate) fn take_version_to_save(&mut self) -> Option<String> {
        self.save_version.take()
    }

    /// The version waiting to be installed or downloading, for the tray line.
    #[must_use]
    pub fn available(&self) -> Option<String> {
        match &self.status.as_ref()?.state {
            UpdateState::Available { version, .. }
            | UpdateState::Downloading { version, .. }
            | UpdateState::Ready { version } => Some(version.clone()),
            _ => None,
        }
    }

    /// Whether the install waits for running commands.
    fn waits(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|status| !status.waiting_for.is_empty())
    }

    fn track(&self) -> String {
        self.status
            .as_ref()
            .map_or_else(|| "stable".to_owned(), |status| status.track.clone())
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened | Event::Connected => {
                if !self.online {
                    return Vec::new();
                }
                self.retry_track = true;
                if matches!(event, Event::Connected) {
                    vec![Effect::SubscribeUpdates]
                } else {
                    vec![Effect::LoadUpdates]
                }
            }
            Event::CheckNow => {
                if !self.online || self.checking {
                    return Vec::new();
                }
                self.checking = true;
                self.error = None;
                self.retry_track = true;
                vec![Effect::CheckUpdates { track: None }]
            }
            Event::SetTrack(track) => {
                if !self.online || track == self.track() {
                    return Vec::new();
                }
                self.checking = true;
                self.error = None;
                // Shown at once; the next status confirms it.
                if let Some(status) = &mut self.status {
                    status.track.clone_from(&track);
                }
                vec![
                    Effect::WriteUpdateSetting {
                        key: SettingKey::UpdatesTrack,
                        value: serde_json::Value::String(track.clone()),
                    },
                    Effect::CheckUpdates {
                        track: Some(track.clone()),
                    },
                    Effect::PushUpdateTrack { track, only: None },
                ]
            }
            Event::SetCheckAutomatically(on) => {
                if !self.online {
                    return Vec::new();
                }
                if let Some(status) = &mut self.status {
                    status.check_automatically = on;
                }
                vec![Effect::WriteUpdateSetting {
                    key: SettingKey::UpdatesCheckAutomatically,
                    value: serde_json::Value::Bool(on),
                }]
            }
            Event::Install => {
                let ready = matches!(
                    self.status.as_ref().map(|status| &status.state),
                    Some(UpdateState::Ready { .. })
                );
                // Pressed on one that waits for commands: go ahead without them.
                let now = self.waits();
                if !self.online || !(ready || now) {
                    return Vec::new();
                }
                self.error = None;
                vec![Effect::InstallUpdate { now }]
            }
            Event::CopyCommand => self
                .status
                .as_ref()
                .and_then(|status| status.command.clone())
                .map(|text| {
                    vec![
                        Effect::CopyText { text },
                        Effect::Toast(Toast::success("Copied the command".to_owned())),
                    ]
                })
                .unwrap_or_default(),
            Event::Status(status) => self.status(status),
            Event::StreamEnded => Vec::new(),
            Event::Failed(failure) => {
                self.checking = false;
                self.error = failure.display();
                // otd going away is the install working.
                if self.installing.is_some() && !failure.is_unanswered() {
                    self.installing = None;
                    self.set_row(THIS, RowState::Failed(failure.message));
                }
                Vec::new()
            }
            Event::UpdateEverything => {
                if !self.online || self.running() {
                    return Vec::new();
                }
                self.planning = true;
                self.error = None;
                self.rows.clear();
                vec![Effect::PlanUpdateEverything]
            }
            Event::Planned { agents, machines } => self.planned(agents, machines),
            Event::AgentDone { driver, result } => {
                let state = match result {
                    Ok(result) if result.ok => RowState::Done(
                        crate::agents::version_number(result.version_after.as_deref()).map_or_else(
                            || "Updated".to_owned(),
                            |version| format!("Updated to {version}"),
                        ),
                    ),
                    Ok(result) => RowState::Failed(agent_failure(&result)),
                    Err(failure) => RowState::Failed(failure.message),
                };
                self.set_row(&format!("agent:{driver}"), state);
                self.advance()
            }
            Event::MachineProgress { name, progress } => {
                let state = match progress {
                    MachineProgress::Working { detail, percent } => {
                        RowState::Working { detail, percent }
                    }
                    MachineProgress::Done(done) => {
                        // It was sent the track on the way.
                        self.track_pending.remove(&name);
                        RowState::Done(done)
                    }
                    MachineProgress::Unreachable(why) => {
                        self.track_pending.insert(name.clone());
                        RowState::Failed(format!("Cannot be reached: {why}"))
                    }
                    MachineProgress::Failed(why) => RowState::Failed(why),
                };
                self.set_row(&format!("machine:{name}"), state);
                self.advance()
            }
            Event::TrackPushed { name, reached } => {
                if reached {
                    self.track_pending.remove(&name);
                } else {
                    self.track_pending.insert(name);
                }
                Vec::new()
            }
            Event::Retry(key) => self.retry(&key),
            Event::LocalChecked(result) => match result {
                Ok(status) => {
                    if matches!(self.row_state(THIS), Some(RowState::Working { .. })) {
                        self.set_row(THIS, Row::working("Checked"));
                    }
                    self.status(status)
                }
                Err(failure) => {
                    self.set_row(THIS, RowState::Failed(failure.message));
                    Vec::new()
                }
            },
        }
    }

    /// An "Update everything" is under way.
    fn running(&self) -> bool {
        self.planning
            || self
                .rows
                .iter()
                .any(|row| matches!(row.state, RowState::Working { .. }))
    }

    fn row_state(&self, key: &str) -> Option<&RowState> {
        self.rows
            .iter()
            .find(|row| row.key == key)
            .map(|row| &row.state)
    }

    fn set_row(&mut self, key: &str, state: RowState) {
        if let Some(row) = self.rows.iter_mut().find(|row| row.key == key) {
            row.state = state;
        }
    }

    fn planned(
        &mut self,
        agents: Result<Vec<AgentStatus>, ClientFailure>,
        machines: Result<Vec<String>, ClientFailure>,
    ) -> Vec<Effect> {
        if !std::mem::take(&mut self.planning) {
            return Vec::new();
        }
        let mut rows = vec![Row {
            key: THIS.to_owned(),
            label: "This computer (app, otd and command-line tools)".to_owned(),
            state: RowState::Waiting,
        }];
        match agents {
            Ok(agents) => rows.extend(agents.iter().filter(|a| a.installed).map(|agent| {
                let state = if agent_needs_update(agent) {
                    RowState::Waiting
                } else if agent.update_command.is_some() {
                    RowState::Done("Up to date".to_owned())
                } else {
                    RowState::Done("Update it the way you installed it".to_owned())
                };
                Row {
                    key: format!("agent:{}", agent.id),
                    label: agent.name.clone(),
                    state,
                }
            })),
            Err(failure) => self.error = Some(format!("Agents: {}", failure.message)),
        }
        let mut effects = Vec::new();
        match machines {
            Ok(machines) => {
                let track = self.track();
                for name in machines {
                    rows.push(Row {
                        key: format!("machine:{name}"),
                        label: name.clone(),
                        state: Row::working("Connecting"),
                    });
                    effects.push(Effect::UpdateLinkedMachine {
                        name,
                        track: track.clone(),
                    });
                }
            }
            // A client that may not list them (a phone) has none to update from here.
            Err(failure) if failure.kind == crate::client::FailureKind::Forbidden => {}
            Err(failure) => self.error = Some(format!("Linked machines: {}", failure.message)),
        }
        self.rows = rows;
        effects.extend(self.advance());
        effects
    }

    /// Start what may start now: the next agent CLI (one at a time, as two package managers
    /// installing at once trip over each other), and this machine once the others are done,
    /// since installing it restarts the app.
    fn advance(&mut self) -> Vec<Effect> {
        let agent_busy = self.rows.iter().any(|row| {
            row.key.starts_with("agent:") && matches!(row.state, RowState::Working { .. })
        });
        if !agent_busy
            && let Some(row) = self
                .rows
                .iter_mut()
                .find(|row| row.key.starts_with("agent:") && row.state == RowState::Waiting)
        {
            row.state = Row::working("Updating");
            let driver = row.key.trim_start_matches("agent:").to_owned();
            return vec![Effect::UpdateEverythingAgent { driver }];
        }
        let others_done = self
            .rows
            .iter()
            .filter(|row| row.key != THIS)
            .all(Row::finished);
        if others_done && self.row_state(THIS) == Some(&RowState::Waiting) {
            self.set_row(THIS, Row::working("Checking"));
            return vec![Effect::CheckUpdatesForRun];
        }
        Vec::new()
    }

    fn retry(&mut self, key: &str) -> Vec<Effect> {
        if !self.online || !matches!(self.row_state(key), Some(RowState::Failed(_))) {
            return Vec::new();
        }
        if let Some(name) = key.strip_prefix("machine:") {
            let name = name.to_owned();
            self.set_row(key, Row::working("Connecting"));
            return vec![Effect::UpdateLinkedMachine {
                name,
                track: self.track(),
            }];
        }
        self.set_row(key, RowState::Waiting);
        self.advance()
    }

    /// Move this machine's row on with what its updater says, installing when it can.
    fn drive_local(&mut self, status: &UpdateStatus) -> Vec<Effect> {
        // "Checking" waits for the check's own answer, not an older status.
        let Some(RowState::Working { detail, .. }) = self.row_state(THIS) else {
            return Vec::new();
        };
        if detail == "Checking" {
            return Vec::new();
        }
        let install = |updates: &mut Self, version: &str| {
            if updates.installing.is_some() {
                return Vec::new();
            }
            updates.installing = Some(version.to_owned());
            updates.set_row(THIS, Row::working(&format!("Installing {version}")));
            vec![Effect::InstallUpdate { now: false }]
        };
        let state = match &status.state {
            UpdateState::UpToDate => match self.installing.take() {
                Some(version) if version != status.current_version => RowState::Failed(format!(
                    "The update to {version} did not take; it is still on {}",
                    status.current_version
                )),
                Some(version) => RowState::Done(format!("Updated to {version}")),
                None => RowState::Done("Up to date".to_owned()),
            },
            UpdateState::Failed { reason } => {
                self.installing = None;
                RowState::Failed(reason.clone())
            }
            UpdateState::Available { version, .. } | UpdateState::Ready { version } => {
                if let Some(reason) = cannot_install(status) {
                    RowState::Failed(reason)
                } else if matches!(status.state, UpdateState::Ready { .. })
                    || status.install_method == InstallMethod::Homebrew
                {
                    return install(self, version);
                } else {
                    Row::working(&format!("Downloading {version}"))
                }
            }
            UpdateState::Downloading {
                version,
                received_bytes,
                total_bytes,
            } => RowState::Working {
                detail: format!("Downloading {version}"),
                percent: Some(percent(*received_bytes, *total_bytes)),
            },
            UpdateState::Installing { version, message } => Row::working(&if message.is_empty() {
                format!("Installing {version}")
            } else {
                message.clone()
            }),
        };
        self.set_row(THIS, state);
        Vec::new()
    }

    fn status(&mut self, status: UpdateStatus) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.checking = false;
        if self.known_version.as_deref() != Some(status.current_version.as_str()) {
            // The first run on this device only records the version; a different one after
            // that is an update that was installed.
            if self.known_version.is_some() {
                effects.push(Effect::Toast(Toast::success(format!(
                    "Updated to {}",
                    status.current_version
                ))));
            }
            self.known_version = Some(status.current_version.clone());
            self.save_version = Some(status.current_version.clone());
        }
        if let UpdateState::Ready { version } = &status.state
            && self.notified.as_deref() != Some(version.as_str())
        {
            self.notified = Some(version.clone());
            effects.push(Effect::NotifyUpdate {
                version: version.clone(),
            });
        }
        if let UpdateState::Failed { reason } = &status.state {
            self.error = Some(reason.clone());
        } else {
            self.error = None;
        }
        effects.extend(self.drive_local(&status));
        let track = status.track.clone();
        self.status = Some(status);
        if std::mem::take(&mut self.retry_track) && !self.track_pending.is_empty() {
            effects.push(Effect::PushUpdateTrack {
                track,
                only: Some(self.track_pending.iter().cloned().collect()),
            });
        }
        effects
    }

    #[must_use]
    pub fn view(&self) -> UpdatesView {
        let track = self.track();
        let installing = matches!(
            self.status.as_ref().map(|status| &status.state),
            Some(UpdateState::Installing { .. })
        );
        let disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if installing && !self.waits() {
            Some("An update is installing.".to_owned())
        } else {
            None
        };
        let tracks = [
            (
                "stable",
                "Stable",
                "Releases that were promoted after a day or more on Nightly. The default.",
            ),
            (
                "nightly",
                "Nightly",
                "Every merge to main, as soon as it is built. Newer, and less settled.",
            ),
        ]
        .into_iter()
        .map(|(id, label, description)| TrackView {
            id: id.to_owned(),
            label: label.to_owned(),
            description: description.to_owned(),
            selected: id == track,
        })
        .collect();
        UpdatesView {
            app_version: ot_client::version::version(),
            daemon_version: self
                .status
                .as_ref()
                .map(|status| status.current_version.clone()),
            track,
            tracks,
            check_automatically: self
                .status
                .as_ref()
                .is_none_or(|status| status.check_automatically),
            checking: self.checking,
            check_label: if self.checking {
                "Checking…".to_owned()
            } else {
                "Check now".to_owned()
            },
            status_line: self.status.as_ref().and_then(status_line),
            card: self.status.as_ref().and_then(card),
            enabled: disabled_reason.is_none(),
            disabled_reason,
            error: self.error.clone(),
            install_method: self
                .status
                .as_ref()
                .map(|status| install_method_label(&status.install_method)),
            can_update_everything: self.online && !installing && !self.running(),
            update_everything_label: if self.running() {
                "Updating…".to_owned()
            } else {
                "Update everything".to_owned()
            },
            rows: self.rows.iter().map(|row| self.row_view(row)).collect(),
            track_note: (!self.track_pending.is_empty()).then(|| {
                format!(
                    "Not reached yet: {}. The {} track is sent when it next connects.",
                    self.track_pending
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", "),
                    if self.track() == "nightly" {
                        "Nightly"
                    } else {
                        "Stable"
                    }
                )
            }),
        }
    }
}

impl Updates {
    fn row_view(&self, row: &Row) -> UpdateRowView {
        let (detail, progress) = match &row.state {
            RowState::Waiting if row.key == THIS => ("Waits for the others".to_owned(), None),
            RowState::Waiting => ("Waiting".to_owned(), None),
            RowState::Working { detail, percent } => (detail.clone(), *percent),
            RowState::Done(done) => (done.clone(), None),
            RowState::Failed(reason) => (reason.clone(), None),
        };
        let failed = matches!(row.state, RowState::Failed(_));
        UpdateRowView {
            key: row.key.clone(),
            label: row.label.clone(),
            detail,
            progress,
            busy: matches!(row.state, RowState::Working { .. }),
            failed,
            can_retry: failed && self.online,
        }
    }
}

fn install_method_label(method: &ot_client::version::InstallMethod) -> String {
    use ot_client::version::InstallMethod as M;
    match method {
        M::Dmg => "Disk image".to_owned(),
        M::Homebrew => "Homebrew".to_owned(),
        M::Script => "Install script".to_owned(),
        M::PackageManager { name } => name.clone(),
        M::Source => "Built from source".to_owned(),
        M::Unknown => "Unknown".to_owned(),
    }
}

fn status_line(status: &UpdateStatus) -> Option<String> {
    match &status.state {
        UpdateState::UpToDate => Some(format!("You are on the latest {} release.", status.track)),
        _ => None,
    }
}

/// The package manager an install belongs to, when apex does not update it itself.
fn managed_by(status: &UpdateStatus) -> Option<String> {
    use ot_client::version::InstallMethod as M;
    match &status.install_method {
        M::PackageManager { name } => Some(name.clone()),
        M::Homebrew | M::Dmg | M::Script | M::Source | M::Unknown => None,
    }
}

fn card(status: &UpdateStatus) -> Option<UpdateCardView> {
    let managed_by = managed_by(status);
    let command = status.command.clone();
    let mut view = UpdateCardView {
        headline: String::new(),
        notes: None,
        progress: None,
        detail: None,
        can_install: false,
        install_label: "Install and restart".to_owned(),
        managed_by: managed_by.clone(),
        command: command.clone(),
        failed: false,
    };
    match &status.state {
        UpdateState::UpToDate => return None,
        UpdateState::Available { version, notes } => {
            view.headline = format!("Version {version} is available");
            view.notes = notes_doc(notes);
            view.detail = managed_by
                .as_ref()
                .map(|name| format!("Updated by {name}."))
                .or_else(|| Some("Downloading starts in a moment.".to_owned()));
        }
        UpdateState::Downloading {
            version,
            received_bytes,
            total_bytes,
        } => {
            view.headline = format!("Downloading version {version}");
            view.progress = Some(percent(*received_bytes, *total_bytes));
            view.detail = Some(format!(
                "{} of {}",
                format_bytes(*received_bytes),
                format_bytes(*total_bytes)
            ));
        }
        UpdateState::Ready { version } => {
            view.headline = format!("Version {version} is ready to install");
            view.can_install = managed_by.is_none();
            view.detail = Some(
                "OpenThrottle restarts to install it. Threads that are working carry on afterwards."
                    .to_owned(),
            );
        }
        UpdateState::Installing { version, .. } if !status.waiting_for.is_empty() => {
            view.headline = format!("Version {version} waits for running commands");
            view.detail = Some(format!(
                "Installs when these finish: {}. No other automation command starts until then. Installing now stops them.",
                status.waiting_for.join(", ")
            ));
            view.can_install = true;
            view.install_label = "Install now anyway".to_owned();
        }
        UpdateState::Installing { version, message } => {
            view.headline = format!("Installing version {version}");
            view.detail = Some(if message.is_empty() {
                "OpenThrottle restarts in a moment.".to_owned()
            } else {
                message.clone()
            });
        }
        UpdateState::Failed { reason } => {
            view.headline = "The last check or install failed".to_owned();
            view.detail = Some(reason.clone());
            view.failed = true;
        }
    }
    Some(view)
}

fn notes_doc(notes: &str) -> Option<Document> {
    let notes = notes.trim();
    (!notes.is_empty()).then(|| ot_markdown::parse_for_view(notes))
}

pub(crate) fn percent(received: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    u8::try_from((received.min(total) * 100) / total).unwrap_or(100)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_client::version::InstallMethod;

    fn status(state: UpdateState, current: &str) -> UpdateStatus {
        UpdateStatus {
            state,
            current_version: current.to_owned(),
            track: "stable".to_owned(),
            install_method: InstallMethod::Dmg,
            check_automatically: true,
            checked_at: None,
            command: None,
            waiting_for: Vec::new(),
        }
    }

    fn online() -> Updates {
        let mut updates = Updates::new();
        updates.set_online(true);
        updates
    }

    #[test]
    fn ready_notifies_once_per_version() {
        let mut updates = online();
        let ready = || {
            status(
                UpdateState::Ready {
                    version: "1.3.0".to_owned(),
                },
                "1.2.0",
            )
        };
        let first = updates.update(Event::Status(ready()));
        assert!(first.contains(&Effect::NotifyUpdate {
            version: "1.3.0".to_owned()
        }));
        let again = updates.update(Event::Status(ready()));
        assert!(
            !again
                .iter()
                .any(|e| matches!(e, Effect::NotifyUpdate { .. }))
        );
        assert_eq!(updates.available().as_deref(), Some("1.3.0"));
    }

    #[test]
    fn a_new_running_version_toasts_after_the_first_one_is_recorded() {
        let mut updates = online();
        let first = updates.update(Event::Status(status(UpdateState::UpToDate, "1.2.0")));
        assert!(first.is_empty());
        assert_eq!(updates.take_version_to_save().as_deref(), Some("1.2.0"));
        let after = updates.update(Event::Status(status(UpdateState::UpToDate, "1.3.0")));
        assert_eq!(after, [Effect::Toast(Toast::success("Updated to 1.3.0"))]);
    }

    #[test]
    fn switching_track_writes_the_setting_and_checks() {
        let mut updates = online();
        updates.update(Event::Status(status(UpdateState::UpToDate, "1.2.0")));
        let effects = updates.update(Event::SetTrack("nightly".to_owned()));
        assert_eq!(effects.len(), 3);
        assert!(matches!(
            &effects[0],
            Effect::WriteUpdateSetting {
                key: SettingKey::UpdatesTrack,
                ..
            }
        ));
        assert_eq!(
            effects[1],
            Effect::CheckUpdates {
                track: Some("nightly".to_owned())
            }
        );
        assert_eq!(updates.view().track, "nightly");
        assert!(
            updates
                .update(Event::SetTrack("nightly".to_owned()))
                .is_empty()
        );
    }

    #[test]
    fn a_package_manager_install_never_offers_install() {
        let mut updates = online();
        let mut s = status(
            UpdateState::Ready {
                version: "1.3.0".to_owned(),
            },
            "1.2.0",
        );
        s.install_method = InstallMethod::PackageManager {
            name: "nix".to_owned(),
        };
        s.command = Some("nix profile upgrade openthrottle".to_owned());
        updates.update(Event::Status(s));
        let card = updates.view().card.expect("a card");
        assert!(!card.can_install);
        assert_eq!(card.managed_by.as_deref(), Some("nix"));
        let copy = updates.update(Event::CopyCommand);
        assert!(copy.contains(&Effect::CopyText {
            text: "nix profile upgrade openthrottle".to_owned()
        }));
    }

    #[test]
    fn an_update_that_waits_for_commands_names_them_and_can_go_ahead() {
        let mut updates = online();
        let version = "1.3.0".to_owned();
        let ready = status(
            UpdateState::Ready {
                version: version.clone(),
            },
            "1.2.0",
        );
        updates.update(Event::Status(ready));
        assert_eq!(
            updates.update(Event::Install),
            [Effect::InstallUpdate { now: false }]
        );
        let mut waits = status(
            UpdateState::Installing {
                version,
                message: "Waiting for Build to finish".to_owned(),
            },
            "1.2.0",
        );
        waits.waiting_for = vec!["Build".to_owned()];
        updates.update(Event::Status(waits.clone()));
        let view = updates.view();
        assert!(view.enabled && !view.can_update_everything);
        let card = view.card.expect("a card");
        assert!(card.can_install && card.detail.is_some_and(|text| text.contains("Build")));
        assert_eq!(
            updates.update(Event::Install),
            [Effect::InstallUpdate { now: true }]
        );
        // Once it installs there is nothing left to press.
        waits.waiting_for.clear();
        updates.update(Event::Status(waits));
        assert!(!updates.view().card.expect("a card").can_install);
        assert!(updates.update(Event::Install).is_empty());
    }

    fn everything() -> (Updates, Vec<Effect>) {
        let mut updates = online();
        updates.restore(&UpdatesPrefs::default());
        updates.update(Event::Status(status(UpdateState::UpToDate, "1.2.0")));
        updates.update(Event::UpdateEverything);
        let effects = updates.update(Event::Planned {
            agents: Ok(Vec::new()),
            machines: Ok(vec!["studio".to_owned(), "mini".to_owned()]),
        });
        (updates, effects)
    }

    fn machine(updates: &mut Updates, name: &str, progress: MachineProgress) -> Vec<Effect> {
        updates.update(Event::MachineProgress {
            name: name.to_owned(),
            progress,
        })
    }

    #[test]
    fn this_machine_goes_last_and_an_unreachable_one_does_not_stop_it() {
        let (mut updates, effects) = everything();
        assert_eq!(effects.len(), 2, "both linked machines start: {effects:?}");
        let gone = MachineProgress::Unreachable("No answer.".to_owned());
        assert!(machine(&mut updates, "mini", gone).is_empty());
        let done = MachineProgress::Done("Updated to 1.3.0".to_owned());
        assert_eq!(
            machine(&mut updates, "studio", done),
            [Effect::CheckUpdatesForRun]
        );
        let ready = UpdateState::Ready {
            version: "1.3.0".to_owned(),
        };
        let effects = updates.update(Event::LocalChecked(Ok(status(ready, "1.2.0"))));
        assert!(effects.contains(&Effect::InstallUpdate { now: false }));

        // What failed survives the restart the install causes, and can be retried.
        let saved = updates.prefs().expect("prefs");
        assert_eq!(saved.failures.len(), 1);
        assert_eq!(saved.track_pending, ["mini"]);
        let mut restarted = online();
        restarted.restore(&saved);
        let view = restarted.view();
        assert!(view.rows[0].can_retry && view.rows[0].detail.starts_with("Cannot be reached"));
        assert!(matches!(
            restarted
                .update(Event::Retry("machine:mini".to_owned()))
                .as_slice(),
            [Effect::UpdateLinkedMachine { name, .. }] if name == "mini"
        ));
    }

    #[test]
    fn a_pending_track_is_sent_again_on_the_next_connection() {
        let mut updates = online();
        updates.restore(&UpdatesPrefs {
            track_pending: vec!["mini".to_owned()],
            failures: Vec::new(),
        });
        updates.update(Event::Connected);
        let effects = updates.update(Event::Status(status(UpdateState::UpToDate, "1.2.0")));
        assert!(effects.contains(&Effect::PushUpdateTrack {
            track: "stable".to_owned(),
            only: Some(vec!["mini".to_owned()]),
        }));
        updates.update(Event::TrackPushed {
            name: "mini".to_owned(),
            reached: true,
        });
        assert!(updates.view().track_note.is_none());
    }

    #[test]
    fn download_progress_is_a_percentage() {
        assert_eq!(percent(50, 200), 25);
        assert_eq!(percent(5, 0), 0);
        assert_eq!(percent(300, 200), 100);
    }
}
