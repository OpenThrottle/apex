//! The detail's Saved state tab (plan 01a2cfe3, B5 and B6): what the automation's scripts keep from
//! one run to the next with `ot state`. Each key has its size and when it was last set, and shows
//! its value when opened, as plain text. The user can delete a key or, once confirmed, all of them;
//! a paired device only looks. The tab is there only while something is saved.
//!
//! otd reports each write as a change of the automation, which reloads the list and the open value,
//! so both follow a run while it writes. Answers carry a token that only grows: a slow answer never
//! replaces a newer one.

use ot_client::{AutomationStateEntry, SavedValue};

use super::{AutomationDetailInput, AutomationDetailScreen, AutomationDetailTab, relative_time};
use crate::app::Intent;
use crate::automation_worktrees::format_bytes;
use crate::client::{ClientFailure, FailureKind};
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::route_toolbar::ToolbarActionView;
use crate::toasts::Toast;

/// What the user can do on the tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavedStateInput {
    /// Show a key's value, or hide it. One is open at a time.
    Toggle {
        key: String,
    },
    Delete {
        key: String,
    },
    /// Asks first.
    Clear,
    ConfirmClear,
    CancelClear,
}

/// A change to the saved state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavedStateWrite {
    Delete { key: String },
    Clear,
}

/// An answer to one of the tab's calls.
#[derive(Clone, Debug, PartialEq)]
pub enum SavedStateUpdate {
    Listed {
        token: u64,
        outcome: Result<Vec<AutomationStateEntry>, ClientFailure>,
    },
    /// `None`: the key is gone.
    Value {
        key: String,
        token: u64,
        outcome: Result<Option<SavedValue>, ClientFailure>,
    },
    Wrote {
        write: SavedStateWrite,
        outcome: Result<(), ClientFailure>,
    },
}

/// The tab, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationSavedStateView {
    /// "3 keys · 2 KB".
    pub summary: String,
    /// How long it is kept and that it is not encrypted; on a paired device also where to change it.
    pub note: String,
    pub rows: Vec<AutomationSavedKeyView>,
    /// "Clear all"; `None` where it can only be viewed.
    pub clear: Option<ToolbarActionView>,
    /// Clear all was pressed: ask.
    pub confirm: Option<AutomationSavedStateConfirmView>,
}

/// One saved key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationSavedKeyView {
    pub key: String,
    /// "12 bytes", "3 KB".
    pub size_label: String,
    /// "2 min ago".
    pub changed_label: String,
    pub open: bool,
    /// Its value while open. A script wrote it: draw it as plain text, never as Markdown or HTML.
    pub value: Option<String>,
    /// In place of the value, or over an old one: "Loading…", "The value is empty", why it could not
    /// be read.
    pub value_note: Option<String>,
    /// `None` where it can only be viewed.
    pub delete: Option<ToolbarActionView>,
}

/// "Clear all saved state?"
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationSavedStateConfirmView {
    pub title: String,
    pub message: String,
    pub confirm: ToolbarActionView,
    pub cancel: ToolbarActionView,
}

/// The key whose value shows.
#[derive(Debug)]
struct Open {
    key: String,
    value: Option<SavedValue>,
    error: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct SavedState {
    entries: Vec<AutomationStateEntry>,
    open: Option<Open>,
    /// The last token given out, and those of the newest list and value taken.
    asked: u64,
    listed: u64,
    read: u64,
    writing: bool,
    confirming: bool,
}

impl SavedState {
    pub(super) const fn set_offline(&mut self) {
        self.writing = false;
    }

    /// How many keys there are; `None` while there are none, when the tab is not shown.
    pub(super) fn count(&self) -> Option<u32> {
        (!self.entries.is_empty()).then(|| u32::try_from(self.entries.len()).unwrap_or(u32::MAX))
    }

    const fn token(&mut self) -> u64 {
        self.asked += 1;
        self.asked
    }
}

fn input(input: SavedStateInput) -> Intent {
    Intent::AutomationDetail {
        input: AutomationDetailInput::SavedState { input },
    }
}

impl AutomationDetailScreen {
    /// Read the keys, and the open one's value.
    pub(super) fn load_saved_state(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        let mut effects = vec![Effect::LoadSavedState {
            automation_id: self.automation_id,
            token: self.saved.token(),
        }];
        effects.extend(self.load_saved_value());
        effects
    }

    fn load_saved_value(&mut self) -> Vec<Effect> {
        let Some(key) = self.saved.open.as_ref().map(|open| open.key.clone()) else {
            return Vec::new();
        };
        if !self.online {
            return Vec::new();
        }
        vec![Effect::LoadSavedValue {
            automation_id: self.automation_id,
            key,
            token: self.saved.token(),
        }]
    }

    /// Why the saved state cannot be changed right now.
    fn saved_state_block(&self) -> Option<&'static str> {
        if !self.online {
            Some(OFFLINE_REASON)
        } else if self.saved.writing {
            Some("Saving…")
        } else {
            None
        }
    }

    fn write_saved_state(&mut self, write: SavedStateWrite) -> Vec<Effect> {
        if self.remote || self.saved_state_block().is_some() {
            return Vec::new();
        }
        self.saved.writing = true;
        vec![Effect::WriteSavedState {
            automation_id: self.automation_id,
            write,
        }]
    }

    pub(super) fn saved_state_input(&mut self, input: SavedStateInput) -> Vec<Effect> {
        match input {
            SavedStateInput::Toggle { key } => {
                let was_open = self.saved.open.take().is_some_and(|open| open.key == key);
                if was_open || self.saved.entries.iter().all(|entry| entry.key != key) {
                    return Vec::new();
                }
                self.saved.open = Some(Open {
                    key,
                    value: None,
                    error: None,
                });
                self.load_saved_value()
            }
            SavedStateInput::Delete { key } => {
                self.write_saved_state(SavedStateWrite::Delete { key })
            }
            SavedStateInput::Clear => {
                self.saved.confirming = !self.remote && self.saved_state_block().is_none();
                Vec::new()
            }
            SavedStateInput::CancelClear => {
                self.saved.confirming = false;
                Vec::new()
            }
            SavedStateInput::ConfirmClear => {
                if !std::mem::take(&mut self.saved.confirming) {
                    return Vec::new();
                }
                self.write_saved_state(SavedStateWrite::Clear)
            }
        }
    }

    pub(super) fn saved_state_updated(&mut self, update: SavedStateUpdate) -> Vec<Effect> {
        match update {
            SavedStateUpdate::Listed { token, outcome } => {
                if token <= self.saved.listed {
                    return Vec::new();
                }
                self.saved.listed = token;
                match outcome {
                    Ok(entries) => self.saved_state_listed(entries),
                    // An older otd keeps no state, and a deleted automation has none.
                    Err(failure)
                        if matches!(
                            failure.kind,
                            FailureKind::MethodNotFound | FailureKind::NotFound
                        ) => {}
                    Err(failure) => self.error = failure.display(),
                }
                Vec::new()
            }
            SavedStateUpdate::Value {
                key,
                token,
                outcome,
            } => {
                let Some(open) = self.saved.open.as_mut().filter(|open| open.key == key) else {
                    return Vec::new();
                };
                if token <= self.saved.read {
                    return Vec::new();
                }
                self.saved.read = token;
                match outcome {
                    Ok(Some(value)) => {
                        open.value = Some(value);
                        open.error = None;
                    }
                    // Deleted meanwhile; the list that follows drops its row.
                    Ok(None) => self.saved.open = None,
                    Err(failure) => open.error = failure.display(),
                }
                Vec::new()
            }
            SavedStateUpdate::Wrote { write, outcome } => {
                self.saved.writing = false;
                match outcome {
                    Ok(()) => self.load_saved_state(),
                    Err(failure) => Toast::action_failed(
                        match write {
                            SavedStateWrite::Delete { .. } => "Could not delete the key",
                            SavedStateWrite::Clear => "Could not clear the saved state",
                        },
                        &failure,
                    ),
                }
            }
        }
    }

    fn saved_state_listed(&mut self, entries: Vec<AutomationStateEntry>) {
        self.saved.entries = entries;
        let entries = &self.saved.entries;
        if (self.saved.open.as_ref()).is_some_and(|o| entries.iter().all(|e| e.key != o.key)) {
            self.saved.open = None;
        }
        if entries.is_empty() {
            self.saved.confirming = false;
            // Its tab is gone.
            if self.tab == AutomationDetailTab::SavedState {
                self.tab = AutomationDetailTab::Runs;
            }
        }
    }

    /// `None` while nothing is saved.
    pub(super) fn saved_state_tab(&self, name: &str, now: i64) -> Option<AutomationSavedStateView> {
        let count = self.saved.count()?;
        let keys = if count == 1 {
            "1 key".to_owned()
        } else {
            format!("{count} keys")
        };
        let total = self.saved.entries.iter().map(|entry| entry.bytes).sum();
        let action = |label: &str, press: SavedStateInput| {
            (!self.remote).then(|| {
                let action = ToolbarActionView::new(label, input(press));
                match self.saved_state_block() {
                    Some(reason) => action.disabled(reason),
                    None => action,
                }
            })
        };
        let rows = self.saved.entries.iter().map(|entry| {
            let open = self
                .saved
                .open
                .as_ref()
                .filter(|open| open.key == entry.key);
            AutomationSavedKeyView {
                key: entry.key.clone(),
                size_label: format_bytes(entry.bytes),
                changed_label: relative_time(now, entry.updated_at.0),
                open: open.is_some(),
                value: open
                    .and_then(|open| open.value.as_ref())
                    .map(|value| value.0.clone())
                    .filter(|value| !value.is_empty()),
                value_note: open.and_then(|open| self.value_note(open)),
                delete: action(
                    "Delete",
                    SavedStateInput::Delete {
                        key: entry.key.clone(),
                    },
                ),
            }
        });
        let mut note =
            "Scripts keep this from one run to the next with ot state. It stays until the \
                        automation is deleted, and is stored unencrypted."
                .to_owned();
        if self.remote {
            note.push_str(" Change it on the computer the automation runs on.");
        }
        Some(AutomationSavedStateView {
            summary: format!("{keys} · {}", format_bytes(total)),
            note,
            rows: rows.collect(),
            clear: action("Clear all", SavedStateInput::Clear),
            confirm: self
                .saved
                .confirming
                .then(|| AutomationSavedStateConfirmView {
                    title: "Clear all saved state?".to_owned(),
                    message: format!(
                        "This deletes {keys} of “{name}”. Its next run starts with nothing saved. \
                         You cannot undo this."
                    ),
                    confirm: ToolbarActionView::new(
                        "Clear all",
                        input(SavedStateInput::ConfirmClear),
                    ),
                    cancel: ToolbarActionView::new("Cancel", input(SavedStateInput::CancelClear)),
                }),
        })
    }

    fn value_note(&self, open: &Open) -> Option<String> {
        match (&open.error, &open.value) {
            (Some(error), _) => Some(error.clone()),
            (None, Some(value)) => value.0.is_empty().then(|| "The value is empty.".to_owned()),
            (None, None) if !self.online => Some(OFFLINE_REASON.to_owned()),
            (None, None) => Some("Loading…".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::UnixMillis;

    use super::super::Event;
    use super::super::tests::{screen, view};
    use super::*;
    use crate::automations::tests::{NOW, item};

    fn entry(key: &str, bytes: u64) -> AutomationStateEntry {
        AutomationStateEntry {
            key: key.to_owned(),
            bytes,
            updated_at: UnixMillis(NOW - 120_000),
        }
    }

    fn update(screen: &mut AutomationDetailScreen, update: SavedStateUpdate) -> Vec<Effect> {
        let automation_id = screen.automation_id();
        screen.update(Event::SavedState {
            automation_id,
            update,
        })
    }

    fn press(screen: &mut AutomationDetailScreen, input: SavedStateInput) -> Vec<Effect> {
        screen.update(Event::Input(AutomationDetailInput::SavedState { input }))
    }

    fn listed(screen: &mut AutomationDetailScreen, entries: &[AutomationStateEntry]) {
        let token = screen.saved.token();
        let outcome = Ok(entries.to_vec());
        update(screen, SavedStateUpdate::Listed { token, outcome });
    }

    fn toggle(screen: &mut AutomationDetailScreen, key: &str) -> Vec<Effect> {
        let key = key.to_owned();
        press(screen, SavedStateInput::Toggle { key })
    }

    fn value(screen: &mut AutomationDetailScreen, key: &str, token: u64, text: &str) {
        let outcome = Ok(Some(SavedValue(text.to_owned())));
        let key = key.to_owned();
        update(
            screen,
            SavedStateUpdate::Value {
                key,
                token,
                outcome,
            },
        );
    }

    fn opened() -> AutomationDetailScreen {
        let mut screen = screen(Some(item("Triage", NOW, true)));
        screen.update(Event::Opened);
        screen
    }

    fn tab(screen: &AutomationDetailScreen) -> AutomationSavedStateView {
        view(screen).saved_state_tab.expect("a saved state tab")
    }

    fn labels(screen: &AutomationDetailScreen) -> Vec<String> {
        view(screen).tabs.into_iter().map(|t| t.label).collect()
    }

    #[test]
    fn the_tab_is_there_only_while_something_is_saved() {
        let mut screen = opened();
        listed(&mut screen, &[]);
        assert_eq!(view(&screen).saved_state_tab, None);
        assert!(!labels(&screen).contains(&"Saved state".to_owned()));

        listed(&mut screen, &[entry("cursor", 1), entry("seen", 2047)]);
        screen.update(Event::Input(AutomationDetailInput::SetTab {
            tab: AutomationDetailTab::SavedState,
        }));
        assert!(labels(&screen).contains(&"Saved state".to_owned()));
        let tab = tab(&screen);
        assert_eq!(tab.summary, "2 keys · 2 KB");
        assert!(tab.note.contains("unencrypted"));
        let row = &tab.rows[0];
        assert_eq!(
            (row.key.as_str(), row.size_label.as_str()),
            ("cursor", "1 byte")
        );
        assert_eq!(row.changed_label, "2 min ago");
        assert!(!row.open && row.value.is_none());

        listed(&mut screen, &[]);
        let v = view(&screen);
        assert_eq!(
            (v.tab, v.saved_state_tab),
            (AutomationDetailTab::Runs, None)
        );
    }

    #[test]
    fn an_opened_value_is_the_text_as_saved_and_follows_a_run_that_writes() {
        let mut screen = opened();
        listed(&mut screen, &[entry("page", 9), entry("none", 0)]);
        let asked = toggle(&mut screen, "page");
        let [Effect::LoadSavedValue { key, token, .. }] = &asked[..] else {
            panic!("{asked:?}");
        };
        assert_eq!(key, "page");
        assert_eq!(tab(&screen).rows[0].value_note.as_deref(), Some("Loading…"));
        value(&mut screen, "page", *token, "<b>x</b> *y*");
        let row = &tab(&screen).rows[0];
        assert_eq!(row.value.as_deref(), Some("<b>x</b> *y*"));
        assert_eq!(row.value_note, None);

        // otd reports the write as a change of the automation.
        let effects = screen.update(Event::Refresh);
        let token = effects.iter().find_map(|effect| match effect {
            Effect::LoadSavedValue { token, .. } => Some(*token),
            _ => None,
        });
        let token = token.expect("the open value is read again");
        value(&mut screen, "page", token, "new");
        value(&mut screen, "page", token - 1, "late answer");
        assert_eq!(tab(&screen).rows[0].value.as_deref(), Some("new"));

        // Another key takes its place, and an answer for the first is dropped.
        toggle(&mut screen, "none");
        let token = screen.saved.asked;
        value(&mut screen, "page", token + 1, "other");
        value(&mut screen, "none", token, "");
        let rows = tab(&screen).rows;
        assert!(!rows[0].open && rows[1].open);
        assert_eq!(rows[1].value, None);
        assert_eq!(rows[1].value_note.as_deref(), Some("The value is empty."));
        assert_eq!(toggle(&mut screen, "none"), []);
        assert!(!tab(&screen).rows[1].open);
    }

    #[test]
    fn a_key_is_deleted_at_once_and_all_of_them_only_when_confirmed() {
        let mut screen = opened();
        listed(&mut screen, &[entry("a", 1), entry("b", 1)]);
        let automation_id = screen.automation_id();
        let write = |write| {
            vec![Effect::WriteSavedState {
                automation_id,
                write,
            }]
        };
        let delete = || SavedStateInput::Delete {
            key: "a".to_owned(),
        };
        let deleted = SavedStateWrite::Delete {
            key: "a".to_owned(),
        };
        assert_eq!(press(&mut screen, delete()), write(deleted.clone()));
        assert!(!tab(&screen).clear.is_some_and(|clear| clear.enabled()));
        assert_eq!(press(&mut screen, delete()), []);
        let effects = update(
            &mut screen,
            SavedStateUpdate::Wrote {
                write: deleted,
                outcome: Ok(()),
            },
        );
        assert!(matches!(effects[..], [Effect::LoadSavedState { .. }]));

        assert_eq!(press(&mut screen, SavedStateInput::ConfirmClear), []);
        assert_eq!(press(&mut screen, SavedStateInput::Clear), []);
        let confirm = tab(&screen).confirm.expect("it asks");
        assert!(confirm.message.contains("2 keys of “Triage”"));
        press(&mut screen, SavedStateInput::CancelClear);
        assert_eq!(press(&mut screen, SavedStateInput::ConfirmClear), []);
        press(&mut screen, SavedStateInput::Clear);
        assert_eq!(
            press(&mut screen, SavedStateInput::ConfirmClear),
            write(SavedStateWrite::Clear)
        );
        assert_eq!(tab(&screen).confirm, None);
        let failed = ClientFailure::new(FailureKind::Other, "disk full");
        let effects = update(
            &mut screen,
            SavedStateUpdate::Wrote {
                write: SavedStateWrite::Clear,
                outcome: Err(failed),
            },
        );
        assert!(matches!(effects[..], [Effect::Toast(_)]));
        assert!(tab(&screen).clear.is_some_and(|clear| clear.enabled()));
    }

    #[test]
    fn a_paired_device_opens_a_value_and_changes_nothing() {
        let mut screen = opened();
        screen.set_remote(true);
        listed(&mut screen, &[entry("a", 1)]);
        let v = tab(&screen);
        assert!(v.clear.is_none() && v.rows[0].delete.is_none());
        assert!(v.note.contains("on the computer"));
        let key = "a".to_owned();
        assert_eq!(press(&mut screen, SavedStateInput::Delete { key }), []);
        press(&mut screen, SavedStateInput::Clear);
        assert_eq!(press(&mut screen, SavedStateInput::ConfirmClear), []);
        assert_eq!(toggle(&mut screen, "a").len(), 1);
    }

    #[test]
    fn an_otd_without_saved_state_shows_no_tab_and_no_error() {
        let mut screen = opened();
        for (kind, shown) in [
            (FailureKind::MethodNotFound, false),
            (FailureKind::Other, true),
        ] {
            let token = screen.saved.token();
            let outcome = Err(ClientFailure::new(kind, "no"));
            update(&mut screen, SavedStateUpdate::Listed { token, outcome });
            let v = view(&screen);
            assert_eq!((v.saved_state_tab, v.banner.is_some()), (None, shown));
        }
    }
}
