//! Settings › Agent CLIs › Usage sources (plan 01a2d21c): the HTTP endpoints that report quotas, which
//! `otd` reads beside the agents' own limits. Each can be added, changed, tried and removed.
//!
//! A typed token is in no state here: it comes with [`UsageSourcesInput::Save`] or `Test` and goes out
//! in the effect, and neither prints it. A saved one is only ever a masked hint.

use std::fmt;

use ot_client::domain::{SourceAccount, UsageSource, UsageSourceId};
use ot_client::{UsageSourceDraft, UsageSourceTest, UsageSourceToken};

use crate::client::{ClientFailure, FailureKind};
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;

/// Said instead of the sources when `otd` has no such method.
const TOO_OLD: &str =
    "The OpenThrottle on this computer is too old for usage sources. Update it to add one.";
const NO_ACCESS: &str = "This device needs full access to change usage sources.";

/// What the user can do in the section. A source is named by its id.
#[derive(Clone, PartialEq, Eq)]
pub enum UsageSourcesInput {
    /// "Add source": open the sheet, empty.
    Add,
    /// Open the sheet on a source.
    Edit {
        id: String,
    },
    /// Close the sheet; what was typed goes.
    Close,
    SetLabel {
        text: String,
    },
    SetUrl {
        text: String,
    },
    /// "Remove token" in the sheet, or keep it after all. It goes when the source is saved.
    DropToken {
        drop: bool,
    },
    /// Save the sheet. An empty `token` leaves the saved one.
    Save {
        token: String,
    },
    /// Ask the source as the sheet has it, saving nothing.
    Test {
        token: String,
    },
    /// Ask a saved source.
    TestSaved {
        id: String,
    },
    /// "Remove": ask first.
    Remove {
        id: String,
    },
    KeepIt,
    /// Remove the source that was asked about.
    ConfirmRemove,
}

// By hand so a token never prints, nor an address, which may be typed with a password in it.
impl fmt::Debug for UsageSourcesInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let named = |f: &mut fmt::Formatter<'_>, name: &str, id: &String| {
            f.debug_struct(name).field("id", id).finish()
        };
        match self {
            Self::Add => f.write_str("Add"),
            Self::Edit { id } => named(f, "Edit", id),
            Self::Close => f.write_str("Close"),
            Self::SetLabel { .. } => f.write_str("SetLabel"),
            Self::SetUrl { .. } => f.write_str("SetUrl(<hidden>)"),
            Self::DropToken { drop } => f.debug_struct("DropToken").field("drop", drop).finish(),
            Self::Save { .. } => f.write_str("Save(<hidden>)"),
            Self::Test { .. } => f.write_str("Test(<hidden>)"),
            Self::TestSaved { id } => named(f, "TestSaved", id),
            Self::Remove { id } => named(f, "Remove", id),
            Self::KeepIt => f.write_str("KeepIt"),
            Self::ConfirmRemove => f.write_str("ConfirmRemove"),
        }
    }
}

/// What can happen to the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(UsageSourcesInput),
    Loaded(Vec<UsageSource>),
    LoadFailed(ClientFailure),
    /// A source was saved or removed; these are the sources since.
    Written(Vec<UsageSource>),
    WriteFailed(ClientFailure),
    /// `test` is the one that was started last, or its answer is dropped.
    Tested {
        test: u64,
        /// [`test_view`] of what came back.
        shown: UsageSourceTestView,
    },
}

/// How a test went. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageSourceTestView {
    /// "2 accounts found", "Testing…", or why it failed.
    pub text: String,
    pub tone: Tone,
    /// "My coding plan: Monthly budget 35% used", and a skipped account with its reason.
    pub accounts: Vec<String>,
}

/// One source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageSourceRowView {
    pub id: String,
    pub label: String,
    /// "https://quota.example.com/limits · Token quot…6789".
    pub description: String,
    pub test: Option<UsageSourceTestView>,
    /// "Remove" was pressed: ask.
    pub confirming: bool,
}

/// The sheet that adds or changes a source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageSourceSheetView {
    /// "Add a usage source".
    pub heading: String,
    pub label: String,
    pub url: String,
    /// "Saved: quot…6789. Leave the field empty to keep it."
    pub token_note: String,
    /// "Remove token", or "Keep token" once that was pressed; `None` when none is saved.
    pub drop_label: Option<String>,
    pub dropping: bool,
    /// Name and address are filled in and nothing is under way.
    pub can_save: bool,
    pub can_test: bool,
    /// The fields can be changed.
    pub enabled: bool,
    pub save_label: String,
    pub test: Option<UsageSourceTestView>,
    pub error: Option<String>,
}

/// The section, ready to draw. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageSourcesView {
    /// "Usage sources".
    pub heading: String,
    pub description: String,
    pub rows: Vec<UsageSourceRowView>,
    /// In place of the rows: loading, none yet, or `otd` is too old.
    pub empty_label: Option<String>,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
    pub sheet: Option<UsageSourceSheetView>,
}

#[derive(Default)]
struct Sheet {
    id: Option<UsageSourceId>,
    label: String,
    url: String,
    /// The saved token's.
    hint: Option<String>,
    dropping: bool,
    error: Option<String>,
}

/// What a test is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tried {
    Sheet,
    Saved(UsageSourceId),
}

struct Trial {
    of: Tried,
    number: u64,
    /// `None` while it runs.
    shown: Option<UsageSourceTestView>,
}

/// The model.
#[derive(Default)]
pub(crate) struct UsageSources {
    online: bool,
    /// `None` until read.
    sources: Option<Vec<UsageSource>>,
    /// `otd` has no such method.
    unsupported: bool,
    error: Option<String>,
    sheet: Option<Sheet>,
    removing: Option<UsageSourceId>,
    /// A change is being stored.
    writing: bool,
    trial: Option<Trial>,
    trials: u64,
}

// By hand: an address being typed may have a password in it.
impl fmt::Debug for UsageSources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsageSources")
            .field("sources", &self.sources.as_ref().map(Vec::len))
            .field("sheet", &self.sheet.is_some())
            .field("writing", &self.writing)
            .finish_non_exhaustive()
    }
}

/// What to say of a failure; `None` when the connection's own state says it.
fn said(failure: &ClientFailure) -> Option<String> {
    match failure.kind {
        FailureKind::MethodNotFound | FailureKind::Forbidden => Some(NO_ACCESS.to_owned()),
        // It arrives as "invalid input: <why>"; the why is the sentence for people.
        _ => failure
            .display()
            .map(|text| match text.strip_prefix("invalid input: ") {
                Some(why) => why.to_owned(),
                None => text,
            }),
    }
}

/// "My coding plan: Monthly budget 35% used, Weekly 2% used".
fn account_line(account: &SourceAccount) -> String {
    let what = match &account.problem {
        Some(problem) => problem.clone(),
        None if account.windows.is_empty() => "no limits".to_owned(),
        None => account
            .windows
            .iter()
            .map(|window| format!("{} {:.0}% used", window.label, window.used_percent))
            .collect::<Vec<_>>()
            .join(", "),
    };
    format!("{}: {what}", account.label)
}

pub(crate) fn test_view(result: Result<UsageSourceTest, ClientFailure>) -> UsageSourceTestView {
    let failed = |text: String| UsageSourceTestView {
        text,
        tone: Tone::Danger,
        accounts: Vec::new(),
    };
    match result {
        Err(failure) => failed(said(&failure).unwrap_or_else(|| OFFLINE_REASON.to_owned())),
        Ok(UsageSourceTest {
            error: Some(error), ..
        }) => failed(error),
        Ok(UsageSourceTest { accounts, .. }) => {
            let skipped = accounts.iter().filter(|a| a.problem.is_some()).count();
            let found = match accounts.len() - skipped {
                0 => "No accounts found".to_owned(),
                1 => "1 account found".to_owned(),
                n => format!("{n} accounts found"),
            };
            UsageSourceTestView {
                text: if skipped == 0 {
                    found
                } else {
                    format!("{found}, {skipped} skipped")
                },
                tone: if skipped == 0 && !accounts.is_empty() {
                    Tone::Success
                } else {
                    Tone::Warning
                },
                accounts: accounts.iter().map(account_line).collect(),
            }
        }
    }
}

impl UsageSources {
    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.writing = false;
            self.trial = None;
        }
    }

    pub(crate) fn load(&self) -> Vec<Effect> {
        if self.online {
            vec![Effect::LoadUsageSources]
        } else {
            Vec::new()
        }
    }

    fn can_change(&self) -> bool {
        self.online && self.sources.is_some() && !self.writing
    }

    fn source(&self, id: &str) -> Option<&UsageSource> {
        let mut sources = self.sources.iter().flatten();
        sources.find(|source| source.id.to_string() == id)
    }

    /// A test of something that has changed since says nothing about it.
    fn forget_trial(&mut self, of: Tried) {
        if self.trial.as_ref().is_some_and(|trial| trial.of == of) {
            self.trial = None;
        }
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(input) => return self.input(input),
            Event::Loaded(sources) => {
                self.unsupported = false;
                self.error = None;
                // A read that started before a write does not undo what the write answers.
                if !self.writing {
                    self.sources = Some(sources);
                }
            }
            Event::LoadFailed(failure) => {
                if failure.kind == FailureKind::MethodNotFound {
                    self.unsupported = true;
                    self.sources = None;
                    self.error = None;
                } else {
                    self.error = said(&failure);
                }
            }
            Event::Written(sources) => {
                self.writing = false;
                self.error = None;
                self.sheet = None;
                self.removing = None;
                self.trial = None;
                self.sources = Some(sources);
            }
            Event::WriteFailed(failure) => {
                self.writing = false;
                self.removing = None;
                match &mut self.sheet {
                    Some(sheet) => sheet.error = said(&failure),
                    None => self.error = said(&failure),
                }
            }
            Event::Tested { test, shown } => {
                if let Some(trial) = self.trial.as_mut().filter(|trial| trial.number == test) {
                    trial.shown = Some(shown);
                }
            }
        }
        Vec::new()
    }

    fn input(&mut self, input: UsageSourcesInput) -> Vec<Effect> {
        match input {
            UsageSourcesInput::Add if self.can_change() => self.open(Sheet::default()),
            UsageSourcesInput::Edit { id } if self.can_change() => {
                if let Some(source) = self.source(&id).cloned() {
                    self.open(Sheet {
                        id: Some(source.id),
                        label: source.label,
                        url: source.url,
                        hint: source.token_hint,
                        ..Sheet::default()
                    });
                }
            }
            // A save under way goes on, and its failure then shows over the list.
            UsageSourcesInput::Close => {
                self.sheet = None;
                self.forget_trial(Tried::Sheet);
            }
            UsageSourcesInput::SetLabel { text } => {
                if let Some(sheet) = &mut self.sheet {
                    sheet.label = text;
                    sheet.error = None;
                }
            }
            UsageSourcesInput::SetUrl { text } => {
                if let Some(sheet) = &mut self.sheet {
                    sheet.url = text;
                    sheet.error = None;
                }
                self.forget_trial(Tried::Sheet);
            }
            UsageSourcesInput::DropToken { drop } => {
                if let Some(sheet) = &mut self.sheet {
                    sheet.dropping = drop && sheet.hint.is_some();
                    sheet.error = None;
                }
                self.forget_trial(Tried::Sheet);
            }
            UsageSourcesInput::Save { token } if self.can_change() => {
                if let Some((id, draft)) = self.draft(token) {
                    self.writing = true;
                    return vec![Effect::SaveUsageSource { id, draft }];
                }
            }
            UsageSourcesInput::Test { token } if self.can_change() => {
                if let Some((id, draft)) = self.draft(token) {
                    return self.test(Tried::Sheet, id, draft);
                }
            }
            UsageSourcesInput::TestSaved { id } if self.can_change() => {
                if let Some(source) = self.source(&id).cloned() {
                    let draft = UsageSourceDraft {
                        label: source.label,
                        url: source.url,
                        token: None,
                    };
                    return self.test(Tried::Saved(source.id), Some(source.id), draft);
                }
            }
            UsageSourcesInput::Remove { id } if self.can_change() => {
                self.removing = self.source(&id).map(|source| source.id);
            }
            UsageSourcesInput::KeepIt => self.removing = None,
            UsageSourcesInput::ConfirmRemove if self.can_change() => {
                if let Some(id) = self.removing {
                    self.writing = true;
                    self.error = None;
                    return vec![Effect::RemoveUsageSource { id }];
                }
            }
            // Not now.
            _ => {}
        }
        Vec::new()
    }

    fn open(&mut self, sheet: Sheet) {
        self.sheet = Some(sheet);
        self.removing = None;
        self.forget_trial(Tried::Sheet);
    }

    /// What the sheet says, once it has a name and an address.
    fn draft(&mut self, token: String) -> Option<(Option<UsageSourceId>, UsageSourceDraft)> {
        let sheet = self.sheet.as_mut().filter(|sheet| sheet.ready())?;
        sheet.error = None;
        let token = if !token.trim().is_empty() {
            Some(UsageSourceToken { token: Some(token) })
        } else if sheet.dropping {
            Some(UsageSourceToken { token: None })
        } else {
            None
        };
        let draft = UsageSourceDraft {
            label: sheet.label.trim().to_owned(),
            url: sheet.url.trim().to_owned(),
            token,
        };
        Some((sheet.id, draft))
    }

    fn test(
        &mut self,
        of: Tried,
        id: Option<UsageSourceId>,
        draft: UsageSourceDraft,
    ) -> Vec<Effect> {
        self.trials += 1;
        self.trial = Some(Trial {
            of,
            number: self.trials,
            shown: None,
        });
        vec![Effect::TestUsageSource {
            test: self.trials,
            id,
            draft,
        }]
    }

    fn shown_test(&self, of: Tried) -> Option<UsageSourceTestView> {
        let trial = self.trial.as_ref().filter(|trial| trial.of == of)?;
        Some(trial.shown.clone().unwrap_or_else(|| UsageSourceTestView {
            text: "Testing…".to_owned(),
            tone: Tone::Neutral,
            accounts: Vec::new(),
        }))
    }

    pub(crate) fn view(&self) -> UsageSourcesView {
        let rows: Vec<UsageSourceRowView> = self
            .sources
            .iter()
            .flatten()
            .map(|source| UsageSourceRowView {
                id: source.id.to_string(),
                label: source.label.clone(),
                description: match &source.token_hint {
                    Some(hint) => format!("{} · Token {hint}", source.url),
                    None => format!("{} · No token", source.url),
                },
                test: self.shown_test(Tried::Saved(source.id)),
                confirming: self.removing == Some(source.id),
            })
            .collect();
        let empty_label = if self.unsupported {
            Some(TOO_OLD)
        } else if self.sources.is_none() && self.error.is_none() {
            Some(if self.online {
                "Loading…"
            } else {
                OFFLINE_REASON
            })
        } else if rows.is_empty() && self.sources.is_some() {
            Some("No sources yet.")
        } else {
            None
        };
        UsageSourcesView {
            heading: "Usage sources".to_owned(),
            description: "HTTP endpoints that report quotas in T3 Code's JSON format, for a plan no \
                          agent reports itself. Each is asked when you look at your limits, at most \
                          every 5 minutes."
                .to_owned(),
            rows,
            empty_label: empty_label.map(str::to_owned),
            enabled: self.can_change(),
            disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            error: self.error.clone(),
            sheet: self.sheet.as_ref().map(|sheet| self.sheet_view(sheet)),
        }
    }

    fn sheet_view(&self, sheet: &Sheet) -> UsageSourceSheetView {
        let test = self.shown_test(Tried::Sheet);
        let testing = self
            .trial
            .as_ref()
            .is_some_and(|trial| trial.of == Tried::Sheet && trial.shown.is_none());
        let ready = sheet.ready() && self.can_change();
        UsageSourceSheetView {
            heading: if sheet.id.is_some() {
                "Edit usage source"
            } else {
                "Add a usage source"
            }
            .to_owned(),
            label: sheet.label.clone(),
            url: sheet.url.clone(),
            token_note: match &sheet.hint {
                Some(_) if sheet.dropping => "The saved token is removed when you save.".to_owned(),
                Some(hint) => format!("Saved: {hint}. Leave this empty to keep it."),
                None => "Sent as a bearer token to this address only. It is kept in the secret \
                         store, not with the address."
                    .to_owned(),
            },
            drop_label: sheet.hint.is_some().then(|| {
                if sheet.dropping {
                    "Keep token"
                } else {
                    "Remove token"
                }
                .to_owned()
            }),
            dropping: sheet.dropping,
            can_save: ready,
            can_test: ready && !testing,
            enabled: !self.writing,
            save_label: if self.writing { "Saving…" } else { "Save" }.to_owned(),
            test,
            error: sheet.error.clone(),
        }
    }
}

impl Sheet {
    fn ready(&self) -> bool {
        !self.label.trim().is_empty() && !self.url.trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{LimitWindow, LimitWindowKind};

    use super::*;

    fn source(label: &str, hint: Option<&str>) -> UsageSource {
        UsageSource {
            id: UsageSourceId::new_v7(),
            label: label.to_owned(),
            url: "https://quota.example.com/limits".to_owned(),
            token_hint: hint.map(str::to_owned),
        }
    }

    fn model(sources: Vec<UsageSource>) -> UsageSources {
        let mut model = UsageSources::default();
        model.set_online(true);
        model.update(Event::Loaded(sources));
        model
    }

    fn input(model: &mut UsageSources, input: UsageSourcesInput) -> Vec<Effect> {
        model.update(Event::Input(input))
    }

    fn fill(model: &mut UsageSources) {
        input(model, UsageSourcesInput::Add);
        let text = "Mine".to_owned();
        input(model, UsageSourcesInput::SetLabel { text });
        let text = "https://a.test/".to_owned();
        input(model, UsageSourcesInput::SetUrl { text });
    }

    #[test]
    fn a_source_is_added_once_it_has_a_name_and_an_address() {
        let mut model = model(Vec::new());
        assert_eq!(model.view().empty_label.as_deref(), Some("No sources yet."));
        input(&mut model, UsageSourcesInput::Add);
        let token = String::new;
        assert_eq!(
            input(&mut model, UsageSourcesInput::Save { token: token() }),
            []
        );
        fill(&mut model);
        let save = UsageSourcesInput::Save {
            token: "hunter2".to_owned(),
        };
        assert!(!format!("{save:?}").contains("hunter2"));
        let effects = input(&mut model, save);
        assert!(!format!("{effects:?}").contains("hunter2"));
        let [Effect::SaveUsageSource { id: None, draft }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        let sent = draft
            .token
            .as_ref()
            .and_then(|token| token.token.as_deref());
        assert_eq!(sent, Some("hunter2"));
        assert!(!model.view().sheet.is_some_and(|sheet| sheet.can_save));
        model.update(Event::Written(vec![source("Mine", Some("…"))]));
        let view = model.view();
        assert!(view.sheet.is_none());
        assert_eq!(
            view.rows[0].description,
            "https://quota.example.com/limits · Token …"
        );
    }

    #[test]
    fn a_refusal_keeps_the_sheet_and_says_why() {
        let mut model = model(Vec::new());
        fill(&mut model);
        let token = String::new();
        input(&mut model, UsageSourcesInput::Save { token });
        model.update(Event::WriteFailed(ClientFailure::new(
            FailureKind::Invalid,
            "invalid input: Use https://.",
        )));
        let sheet = model.view().sheet.expect("still open");
        assert_eq!(sheet.error.as_deref(), Some("Use https://."));
        assert_eq!(sheet.label, "Mine");
        assert!(sheet.can_save);
    }

    #[test]
    fn a_saved_token_is_kept_dropped_or_replaced() {
        let saved = source("Mine", Some("quot…6789"));
        let id = saved.id.to_string();
        let mut model = model(vec![saved]);
        let mut sent = |drop: bool, token: &str| {
            input(&mut model, UsageSourcesInput::Edit { id: id.clone() });
            input(&mut model, UsageSourcesInput::DropToken { drop });
            let token = token.to_owned();
            let effects = input(&mut model, UsageSourcesInput::Test { token });
            match effects.into_iter().next() {
                Some(Effect::TestUsageSource { draft, .. }) => draft.token.map(|t| t.token),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(sent(false, " "), None);
        assert_eq!(sent(true, ""), Some(None));
        assert_eq!(sent(true, "new"), Some(Some("new".to_owned())));
    }

    #[test]
    fn a_test_shows_each_account_and_an_older_answer_is_dropped() {
        let saved = source("Mine", None);
        let id = saved.id.to_string();
        let mut model = model(vec![saved]);
        let account = |label: &str, problem: Option<&str>| SourceAccount {
            id: None,
            label: label.to_owned(),
            agent: None,
            read_at: None,
            windows: if problem.is_none() {
                vec![LimitWindow {
                    id: "m".to_owned(),
                    label: "Monthly budget".to_owned(),
                    kind: LimitWindowKind::Monthly,
                    duration_minutes: None,
                    used_percent: 35.0,
                    resets_at: None,
                }]
            } else {
                Vec::new()
            },
            problem: problem.map(str::to_owned),
        };
        let answer = |test| Event::Tested {
            test,
            shown: test_view(Ok(UsageSourceTest {
                accounts: vec![account("Plan", None), account("Bad", Some("Skipped: no."))],
                error: None,
            })),
        };
        input(&mut model, UsageSourcesInput::TestSaved { id: id.clone() });
        input(&mut model, UsageSourcesInput::TestSaved { id });
        model.update(answer(1));
        let shown = |model: &UsageSources| model.view().rows[0].test.clone().expect("a test");
        assert_eq!(shown(&model).text, "Testing…");
        model.update(answer(2));
        let test = shown(&model);
        assert_eq!(test.text, "1 account found, 1 skipped");
        assert_eq!(
            test.accounts,
            ["Plan: Monthly budget 35% used", "Bad: Skipped: no."]
        );
    }

    #[test]
    fn removing_asks_first() {
        let saved = source("Mine", None);
        let id = saved.id;
        let mut model = model(vec![saved]);
        assert_eq!(input(&mut model, UsageSourcesInput::ConfirmRemove), []);
        let remove = UsageSourcesInput::Remove { id: id.to_string() };
        input(&mut model, remove.clone());
        assert!(model.view().rows[0].confirming);
        input(&mut model, UsageSourcesInput::KeepIt);
        assert!(!model.view().rows[0].confirming);
        input(&mut model, remove);
        assert_eq!(
            input(&mut model, UsageSourcesInput::ConfirmRemove),
            [Effect::RemoveUsageSource { id }]
        );
    }

    #[test]
    fn an_older_daemon_says_so() {
        let mut model = model(Vec::new());
        let failure = ClientFailure::new(FailureKind::MethodNotFound, "no such method");
        model.update(Event::LoadFailed(failure));
        let view = model.view();
        assert_eq!(view.empty_label.as_deref(), Some(TOO_OLD));
        assert!(!view.enabled);
    }
}
