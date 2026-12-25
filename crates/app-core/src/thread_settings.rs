//! Settings › Threads (plan 01a29ab9): whether a thread whose turn hit a usage limit resumes by
//! itself when the limit resets (`chat.autoResume`, global, off by default). otd applies it as
//! the turn settles; this only shows and writes it, and like the other daemon settings it is
//! read-only on a phone.

use ot_client::SettingEntry;
use ot_client::domain::SettingKey;

use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;

/// The key the page shows.
pub(crate) const KEY: SettingKey = SettingKey::ChatAutoResume;
/// The second key: a turn a restart cut off is continued (on by default).
pub(crate) const CONTINUE_KEY: SettingKey = SettingKey::ChatContinueAfterRestart;
const READ_ONLY_REASON: &str = "Thread settings can only be changed from the Mac app";

/// What the user can do on the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadSettingsInput {
    /// The page was shown: read the setting.
    Open,
    /// The automatic resume switch.
    AutoResumeChanged { on: bool },
    /// The "Continue threads after a restart" switch.
    ContinueAfterRestartChanged { on: bool },
}

/// What can happen to the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(ThreadSettingsInput),
    /// The setting was read, or written and read back.
    Loaded(SettingEntry),
    LoadFailed(ClientFailure),
    WriteFailed(ClientFailure),
}

/// The page, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadSettingsView {
    /// "Usage limits".
    pub heading: String,
    /// "Resume threads automatically when a usage limit resets".
    pub auto_resume_label: String,
    pub auto_resume_description: String,
    pub auto_resume: bool,
    /// "Continue threads after a restart".
    pub continue_label: String,
    pub continue_description: String,
    pub continue_after_restart: bool,
    /// "Open changes when a turn edits files": a per-device choice (`ChatPrefs`), off by default,
    /// changed with `Intent::SetAutoOpenChanges`; the app fills it in.
    pub auto_open_changes_label: String,
    pub auto_open_changes_description: String,
    pub auto_open_changes: bool,
    /// "Leave agent credits out of merge messages": a per-device choice (`ChatPrefs`), on by
    /// default, changed with `Intent::SetStripAgentCredits`; the app fills it in.
    pub strip_agent_credits_label: String,
    pub strip_agent_credits_description: String,
    pub strip_agent_credits: bool,
    /// The switch can be used: online, read, not a phone and no write in flight.
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// The page's model.
#[derive(Debug, Default)]
pub struct ThreadSettings {
    online: bool,
    read_only: bool,
    /// The setting as last read.
    auto_resume: Option<bool>,
    continue_after_restart: Option<bool>,
    /// The key of the write in flight.
    last_write: Option<SettingKey>,
    writing: bool,
    error: Option<String>,
}

impl ThreadSettings {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    pub(crate) fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(ThreadSettingsInput::Open) => {
                if self.online {
                    vec![Effect::LoadThreadSettings]
                } else {
                    Vec::new()
                }
            }
            Event::Input(ThreadSettingsInput::AutoResumeChanged { on }) => {
                if !self.view().enabled || self.auto_resume == Some(on) {
                    return Vec::new();
                }
                self.writing = true;
                self.error = None;
                // Shown at once; a refusal puts it back.
                self.auto_resume = Some(on);
                self.last_write = Some(KEY);
                vec![Effect::WriteThreadSetting { key: KEY, on }]
            }
            Event::Input(ThreadSettingsInput::ContinueAfterRestartChanged { on }) => {
                if !self.view().enabled || self.continue_after_restart == Some(on) {
                    return Vec::new();
                }
                self.writing = true;
                self.error = None;
                self.continue_after_restart = Some(on);
                self.last_write = Some(CONTINUE_KEY);
                vec![Effect::WriteThreadSetting {
                    key: CONTINUE_KEY,
                    on,
                }]
            }
            Event::Loaded(entry) => {
                self.writing = false;
                self.error = None;
                if entry.key == KEY {
                    self.auto_resume = Some(entry.value.as_bool().unwrap_or(false));
                } else if entry.key == CONTINUE_KEY {
                    self.continue_after_restart = Some(entry.value.as_bool().unwrap_or(true));
                }
                Vec::new()
            }
            Event::LoadFailed(failure) => {
                self.error = failure.display();
                Vec::new()
            }
            Event::WriteFailed(failure) => {
                self.writing = false;
                self.error = failure.display();
                // Put back whichever switch was flipped last: the one that was just written.
                match self.last_write.take() {
                    Some(CONTINUE_KEY) => {
                        self.continue_after_restart = self.continue_after_restart.map(|on| !on);
                    }
                    _ => self.auto_resume = self.auto_resume.map(|on| !on),
                }
                Vec::new()
            }
        }
    }

    #[must_use]
    pub fn view(&self) -> ThreadSettingsView {
        let disabled_reason = if self.read_only {
            Some(READ_ONLY_REASON.to_owned())
        } else if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else {
            None
        };
        ThreadSettingsView {
            heading: "Usage limits".to_owned(),
            auto_resume_label: "Resume threads automatically when a usage limit resets".to_owned(),
            auto_resume_description: "A thread stopped by a usage limit carries on a minute \
                after the limit resets, as if you had picked Resume at the reset. Sending a \
                message first, or Cancel on the thread, stops it. Weekly limits are left to you."
                .to_owned(),
            auto_resume: self.auto_resume.unwrap_or(false),
            continue_label: "Continue threads after a restart".to_owned(),
            continue_description: "A turn that was running when otd stopped, crashed or updated \
                carries on in the same agent session once otd starts, with a short note saying it \
                restarted. A turn you stopped, or one cut off over a day ago, is left as it is."
                .to_owned(),
            continue_after_restart: self.continue_after_restart.unwrap_or(true),
            auto_open_changes_label: "Open changes when a turn edits files".to_owned(),
            auto_open_changes_description: "When a turn that changed files finishes in the thread \
                you are looking at, show its Changes beside the chat, on what that turn changed. \
                It never takes the keyboard from the composer. This device only."
                .to_owned(),
            auto_open_changes: false,
            strip_agent_credits_label: "Leave agent credits out of merge messages".to_owned(),
            strip_agent_credits_description: "The commit message proposed when you merge a pull \
                request drops Co-authored-by lines that name an agent and Generated with lines. \
                Human co-authors and Plan-Id and Task-Id footers stay. Only the message changes, \
                never the branch. This device only."
                .to_owned(),
            strip_agent_credits: true,
            enabled: disabled_reason.is_none() && self.auto_resume.is_some() && !self.writing,
            disabled_reason,
            error: self.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::SettingsScope;
    use serde_json::json;

    use super::*;

    fn entry(on: bool) -> SettingEntry {
        SettingEntry {
            scope: SettingsScope::Global,
            key: KEY,
            is_set: on,
            value: json!(on),
        }
    }

    #[test]
    fn it_reads_then_writes_the_switch() {
        let mut page = ThreadSettings::new();
        page.set_online(true);
        assert_eq!(
            page.update(Event::Input(ThreadSettingsInput::Open)),
            [Effect::LoadThreadSettings]
        );
        assert!(!page.view().enabled, "not read yet");
        page.update(Event::Loaded(entry(false)));
        let view = page.view();
        assert!(view.enabled && !view.auto_resume, "off by default");

        let on = ThreadSettingsInput::AutoResumeChanged { on: true };
        assert_eq!(
            page.update(Event::Input(on.clone())),
            [Effect::WriteThreadSetting { key: KEY, on: true }]
        );
        assert!(page.view().auto_resume && !page.view().enabled);
        page.update(Event::Loaded(entry(true)));
        assert!(page.view().enabled);
        assert!(page.update(Event::Input(on)).is_empty(), "already on");
    }

    #[test]
    fn a_refused_write_puts_it_back_and_a_phone_cannot_write() {
        let mut page = ThreadSettings::new();
        page.set_online(true);
        page.update(Event::Loaded(entry(false)));
        page.update(Event::Input(ThreadSettingsInput::AutoResumeChanged {
            on: true,
        }));
        page.update(Event::WriteFailed(ClientFailure::new(
            crate::client::FailureKind::Invalid,
            "no",
        )));
        assert!(!page.view().auto_resume);
        assert!(page.view().error.is_some());

        page.set_read_only(true);
        assert!(!page.view().enabled);
        assert!(
            page.update(Event::Input(ThreadSettingsInput::AutoResumeChanged {
                on: true
            }))
            .is_empty()
        );
    }
}
