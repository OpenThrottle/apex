//! Settings › Models › Local models (plan 22da6d99): the OpenAI-compatible endpoint the `local`
//! agent driver runs open models on (Ollama, LM Studio or any other), its optional API key, and a
//! "Test connection" action. A sub-model of the settings screen, built like
//! [`crate::textgen_settings`].
//!
//! The endpoint is edited as a draft and saved with "Save"; the key is saved on its own ("Save
//! key"), is write-only and never comes back, only whether one is saved. "Test connection" asks
//! the endpoint for its models with the draft, so a choice can be tried before it is saved. The
//! URL rules are [`LocalEndpointConfig::resolved_base_url`]'s, not a copy of them. The key never
//! leaves the draft field: it is not in any `Debug` output.

use std::fmt;

use ot_client::{
    LocalEndpointConfig, LocalEndpointKey, LocalEndpointKind, LocalEndpointState,
    LocalEndpointUpdate, LocalModelsTest,
};

use crate::agents::capitalized;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;

/// What the section is for, under its title.
const EXPLANATION: &str = "Run open models from a server on this Mac or your network, such as Ollama or LM Studio. Local models then shows up in the agent picker with the models the server has.";

/// The section's id: what a deep link scrolls to.
pub const ANCHOR: &str = "settings-local-models";

/// The picker's id for "no endpoint configured".
const OFF: &str = "off";

/// What the user did in the section.
#[derive(Clone, PartialEq, Eq)]
pub enum LocalModelsInput {
    /// Read it again.
    Refresh,
    /// A preset was picked: `off`, `ollama`, `lm_studio` or `custom`.
    SetKind {
        kind: String,
    },
    SetBaseUrl {
        text: String,
    },
    /// "Edit URL": let a preset's URL be overridden.
    EditUrl,
    /// "Use default": drop the override and go back to the preset's URL.
    ResetUrl,
    /// The API key field changed.
    SetKey {
        text: String,
    },
    /// Save the draft endpoint.
    Save,
    /// Put the draft back as saved.
    Revert,
    /// Save the typed key.
    SaveKey,
    /// Delete the saved key.
    ClearKey,
    /// Ask the draft endpoint for its models.
    Test,
}

// By hand so the typed key never prints.
impl fmt::Debug for LocalModelsInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refresh => f.write_str("Refresh"),
            Self::SetKind { kind } => f.debug_struct("SetKind").field("kind", kind).finish(),
            Self::SetBaseUrl { text } => f.debug_struct("SetBaseUrl").field("text", text).finish(),
            Self::EditUrl => f.write_str("EditUrl"),
            Self::ResetUrl => f.write_str("ResetUrl"),
            Self::SetKey { .. } => f
                .debug_struct("SetKey")
                .field("text", &"<redacted>")
                .finish(),
            Self::Save => f.write_str("Save"),
            Self::Revert => f.write_str("Revert"),
            Self::SaveKey => f.write_str("SaveKey"),
            Self::ClearKey => f.write_str("ClearKey"),
            Self::Test => f.write_str("Test"),
        }
    }
}

/// What can happen to the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The Agents page was opened or refreshed.
    Opened,
    Input(LocalModelsInput),
    Loaded(LocalEndpointState),
    LoadFailed(ClientFailure),
    /// A save (endpoint or key) came back.
    Saved(LocalEndpointState),
    SaveFailed(ClientFailure),
    Tested(LocalModelsTest),
    TestFailed(ClientFailure),
}

/// One choice in the preset picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalChoiceView {
    /// `off`, `ollama`, `lm_studio` or `custom`: what `SetKind` takes.
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// The outcome of the last "Test connection".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalModelsTestView {
    pub ok: bool,
    /// "3 models found", "No models found", or the error.
    pub text: String,
    /// The model ids found, comma separated, when there are some.
    pub models: Option<String>,
    /// "http://localhost:11434/v1, 0.2 s"; empty on an error with no URL.
    pub detail: String,
}

/// The section, ready to draw. Every string is final copy.
#[derive(Clone, PartialEq, Eq)]
pub struct LocalModelsSettingsView {
    /// The section's id ([`ANCHOR`]).
    pub anchor: String,
    pub title: String,
    pub explanation: String,
    pub loaded: bool,
    /// Off, then the presets.
    pub kinds: Vec<LocalChoiceView>,
    /// The URL, key and test controls are shown (an endpoint is picked).
    pub show_endpoint: bool,
    /// The URL field's text: the preset's own while it is read-only, else the typed one.
    pub base_url: String,
    /// What the field says when empty ("Required, e.g. http://localhost:8080/v1").
    pub base_url_placeholder: String,
    /// The field takes input: a custom endpoint, or a preset being overridden.
    pub base_url_editable: bool,
    /// "Edit URL" is offered (a preset whose URL is read-only).
    pub can_override_url: bool,
    /// "Use default" is offered (a preset being overridden).
    pub can_reset_url: bool,
    /// Why the draft cannot be used: "A custom endpoint needs a base URL".
    pub url_error: Option<String>,
    /// The typed, unsaved key; never a saved one.
    pub key: String,
    /// "A key is saved in the Keychain" or "No key saved. Most local servers need none."
    pub key_status: String,
    pub can_save_key: bool,
    pub can_clear_key: bool,
    /// What is saved: "Using Ollama at http://localhost:11434/v1", "Off", or what is wrong.
    pub status: String,
    pub tone: Tone,
    /// The draft differs from what is saved.
    pub dirty: bool,
    pub can_save: bool,
    pub can_test: bool,
    pub disabled_reason: Option<String>,
    /// A save is in flight.
    pub busy: bool,
    /// A test is in flight.
    pub testing: bool,
    /// What is happening while a test runs ("Asking the server for its models…").
    pub progress: Option<String>,
    pub test: Option<LocalModelsTestView>,
    pub error: Option<String>,
}

// By hand so the typed key never prints.
impl fmt::Debug for LocalModelsSettingsView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalModelsSettingsView")
            .field("loaded", &self.loaded)
            .field("kinds", &self.kinds)
            .field("base_url", &self.base_url)
            .field("base_url_editable", &self.base_url_editable)
            .field("url_error", &self.url_error)
            .field("key", &"<redacted>")
            .field("key_status", &self.key_status)
            .field("status", &self.status)
            .field("tone", &self.tone)
            .field("dirty", &self.dirty)
            .field("can_save", &self.can_save)
            .field("can_test", &self.can_test)
            .field("busy", &self.busy)
            .field("testing", &self.testing)
            .field("test", &self.test)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

/// The key being typed. Its `Debug` hides it.
#[derive(Default)]
struct Draft(String);

impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

#[derive(Debug, Default)]
pub struct LocalModelsSettings {
    online: bool,
    state: Option<LocalEndpointState>,
    draft: LocalEndpointConfig,
    /// A preset's URL is being overridden (the field is open) although no override is typed yet.
    overriding: bool,
    key: Draft,
    loading: bool,
    busy: bool,
    testing: bool,
    /// The draft a running test was asked about; a result for another draft is dropped.
    tested: Option<LocalEndpointConfig>,
    test: Option<LocalModelsTest>,
    error: Option<String>,
}

/// `Some(text)` unless it is blank.
fn some(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Two configs compared as saved: blank text is the same as none.
fn same(a: &LocalEndpointConfig, b: &LocalEndpointConfig) -> bool {
    let norm = |c: &LocalEndpointConfig| (c.kind, c.base_url.as_deref().and_then(some));
    norm(a) == norm(b)
}

fn seconds(ms: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let secs = ms as f64 / 1000.0;
    format!("{secs:.1} s")
}

/// "1 model found", "3 models found".
fn found(count: usize) -> String {
    match count {
        0 => "No models found".to_owned(),
        1 => "1 model found".to_owned(),
        n => format!("{n} models found"),
    }
}

fn kind_id(kind: Option<LocalEndpointKind>) -> &'static str {
    kind.map_or(OFF, LocalEndpointKind::as_str)
}

impl LocalModelsSettings {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The key typed and not saved yet.
    pub(crate) fn typed_key(&self) -> &str {
        &self.key.0
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.busy = false;
            self.testing = false;
            self.tested = None;
        }
    }

    fn saved(&self) -> LocalEndpointConfig {
        self.state
            .as_ref()
            .map(|s| s.config.clone())
            .unwrap_or_default()
    }

    /// The presets as the daemon lists them, else the built-in ones.
    fn presets(&self) -> Vec<(LocalEndpointKind, String, Option<String>)> {
        match &self.state {
            Some(state) if !state.presets.is_empty() => state
                .presets
                .iter()
                .map(|p| (p.kind, p.name.clone(), p.default_base_url.clone()))
                .collect(),
            _ => LocalEndpointKind::ALL
                .into_iter()
                .map(|kind| {
                    (
                        kind,
                        kind.name().to_owned(),
                        kind.default_base_url().map(str::to_owned),
                    )
                })
                .collect(),
        }
    }

    fn default_url(&self) -> Option<String> {
        let kind = self.draft.kind?;
        self.presets()
            .into_iter()
            .find(|(k, ..)| *k == kind)
            .and_then(|(.., url)| url)
    }

    /// The URL field takes input: a custom endpoint, or a preset being overridden.
    fn url_editable(&self) -> bool {
        match self.draft.kind {
            None => false,
            Some(LocalEndpointKind::Custom) => true,
            Some(_) => self.overriding || self.draft.base_url.is_some(),
        }
    }

    /// The draft's rule check, from the one place that knows the rules.
    fn url_error(&self) -> Option<String> {
        self.draft
            .resolved_base_url()
            .err()
            .map(|message| capitalized(&message))
    }

    fn draft_changed(&mut self) {
        self.test = None;
        self.tested = None;
        self.testing = false;
    }

    fn can_act(&self) -> bool {
        self.online && self.state.is_some() && !self.busy
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => {
                self.loading = true;
                vec![Effect::LoadLocalModels]
            }
            Event::Loaded(state) => {
                self.loading = false;
                // A draft being edited survives a reload; an untouched one follows the daemon.
                if same(&self.draft, &self.saved()) {
                    self.draft = state.config.clone();
                }
                self.state = Some(state);
                Vec::new()
            }
            Event::LoadFailed(failure) => {
                self.loading = false;
                if !failure.is_unreachable() {
                    self.error = Some(failure.message);
                }
                Vec::new()
            }
            Event::Saved(state) => {
                self.busy = false;
                self.error = None;
                self.draft = state.config.clone();
                self.overriding = false;
                self.state = Some(state);
                // What the composer and the agent list say about `local` depends on it.
                vec![Effect::LoadAgents]
            }
            Event::SaveFailed(failure) => {
                self.busy = false;
                self.error = Some(failure.message);
                Vec::new()
            }
            Event::Tested(test) => {
                self.testing = false;
                // The draft moved on while it ran: the answer is about another endpoint.
                if self
                    .tested
                    .take()
                    .is_some_and(|asked| same(&asked, &self.draft))
                {
                    self.test = Some(test);
                }
                Vec::new()
            }
            Event::TestFailed(failure) => {
                self.testing = false;
                if self
                    .tested
                    .take()
                    .is_some_and(|asked| same(&asked, &self.draft))
                {
                    self.test = Some(LocalModelsTest {
                        error: Some(failure.message),
                        ..LocalModelsTest::default()
                    });
                }
                Vec::new()
            }
            Event::Input(input) => self.input(input),
        }
    }

    fn input(&mut self, input: LocalModelsInput) -> Vec<Effect> {
        match input {
            LocalModelsInput::Refresh => return self.update(Event::Opened),
            LocalModelsInput::SetKind { kind } => {
                // The base URL stays: switching back restores what was typed.
                self.draft.kind = LocalEndpointKind::parse(&kind);
                self.draft_changed();
            }
            LocalModelsInput::SetBaseUrl { text } => {
                self.draft.base_url = some(&text);
                self.overriding = true;
                self.draft_changed();
            }
            LocalModelsInput::EditUrl => {
                if self.draft.kind.is_some() {
                    self.overriding = true;
                }
            }
            LocalModelsInput::ResetUrl => {
                self.draft.base_url = None;
                self.overriding = false;
                self.draft_changed();
            }
            LocalModelsInput::SetKey { text } => self.key = Draft(text),
            LocalModelsInput::Revert => {
                self.draft = self.saved();
                self.overriding = false;
                self.error = None;
                self.draft_changed();
            }
            LocalModelsInput::Save => {
                if !self.can_act() || self.url_error().is_some() {
                    return Vec::new();
                }
                self.busy = true;
                self.error = None;
                return vec![Effect::SaveLocalModels {
                    update: LocalEndpointUpdate {
                        config: Some(self.draft.clone()),
                        key: None,
                    },
                }];
            }
            LocalModelsInput::SaveKey | LocalModelsInput::ClearKey => {
                let key = match input {
                    LocalModelsInput::SaveKey => match some(&self.key.0) {
                        Some(key) => Some(key),
                        None => return Vec::new(),
                    },
                    _ => None,
                };
                if !self.can_act() {
                    return Vec::new();
                }
                self.busy = true;
                self.error = None;
                self.key = Draft::default();
                return vec![Effect::SaveLocalModels {
                    update: LocalEndpointUpdate {
                        config: None,
                        key: Some(LocalEndpointKey { key }),
                    },
                }];
            }
            LocalModelsInput::Test => {
                if !self.can_test() {
                    return Vec::new();
                }
                self.testing = true;
                self.test = None;
                self.tested = Some(self.draft.clone());
                return vec![Effect::TestLocalModels {
                    config: self.draft.clone(),
                }];
            }
        }
        Vec::new()
    }

    fn can_test(&self) -> bool {
        self.online && !self.testing && self.draft.kind.is_some() && self.url_error().is_none()
    }

    /// The section.
    #[must_use]
    pub fn view(&self) -> LocalModelsSettingsView {
        let draft = &self.draft;
        let state = self.state.clone().unwrap_or_default();
        let mut kinds = vec![LocalChoiceView {
            id: OFF.to_owned(),
            label: "Off".to_owned(),
            selected: draft.kind.is_none(),
        }];
        kinds.extend(
            self.presets()
                .into_iter()
                .map(|(kind, name, _)| LocalChoiceView {
                    id: kind.as_str().to_owned(),
                    label: name,
                    selected: draft.kind == Some(kind),
                }),
        );
        debug_assert!(kinds.iter().any(|k| k.id == kind_id(draft.kind)));

        let editable = self.url_editable();
        let is_custom = draft.kind == Some(LocalEndpointKind::Custom);
        let default_url = self.default_url();
        let base_url = if editable {
            draft.base_url.clone().unwrap_or_default()
        } else {
            default_url.clone().unwrap_or_default()
        };
        let base_url_placeholder = default_url
            .clone()
            .unwrap_or_else(|| "Required, e.g. http://localhost:8080/v1".to_owned());
        let url_error = self.url_error();

        let (status, tone) = if self.state.is_none() {
            (
                if self.loading {
                    "Loading…"
                } else {
                    "Not loaded"
                }
                .to_owned(),
                Tone::Neutral,
            )
        } else if state.config.kind.is_none() {
            ("Off".to_owned(), Tone::Neutral)
        } else if let Some(error) = &state.error {
            (capitalized(error), Tone::Danger)
        } else if let (Some(kind), Some(url)) = (state.config.kind, &state.base_url) {
            (format!("Using {} at {url}", kind.name()), Tone::Success)
        } else {
            ("Not set up yet".to_owned(), Tone::Danger)
        };

        let dirty = !same(draft, &state.config);
        let can_act = self.can_act();
        let key_typed = some(&self.key.0).is_some();
        LocalModelsSettingsView {
            anchor: ANCHOR.to_owned(),
            title: "Local models".to_owned(),
            explanation: EXPLANATION.to_owned(),
            loaded: self.state.is_some(),
            kinds,
            show_endpoint: draft.kind.is_some(),
            base_url,
            base_url_placeholder,
            base_url_editable: editable,
            can_override_url: draft.kind.is_some() && !is_custom && !editable,
            can_reset_url: draft.kind.is_some() && !is_custom && editable,
            url_error,
            key: self.key.0.clone(),
            key_status: match &state.key_reference {
                Some(reference) => format!("Read from 1Password: {reference}"),
                None if state.has_key => "A key is saved in the Keychain".to_owned(),
                None => "No key saved. Most local servers need none.".to_owned(),
            },
            can_save_key: can_act && key_typed,
            can_clear_key: can_act && state.has_key,
            status,
            tone,
            dirty,
            can_save: can_act && dirty && self.url_error().is_none(),
            can_test: self.can_test(),
            disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            busy: self.busy,
            testing: self.testing,
            progress: self
                .testing
                .then(|| "Asking the server for its models…".to_owned()),
            test: self.test.as_ref().map(test_view),
            error: self.error.clone(),
        }
    }
}

fn test_view(test: &LocalModelsTest) -> LocalModelsTestView {
    if let Some(error) = &test.error {
        return LocalModelsTestView {
            ok: false,
            text: capitalized(error),
            models: None,
            detail: String::new(),
        };
    }
    let detail = match &test.base_url {
        Some(url) => format!("{url}, {}", seconds(test.elapsed_ms)),
        None => seconds(test.elapsed_ms),
    };
    LocalModelsTestView {
        ok: !test.models.is_empty(),
        text: found(test.models.len()),
        models: (!test.models.is_empty()).then(|| test.models.join(", ")),
        detail,
    }
}

#[cfg(test)]
mod tests {
    use ot_client::LocalEndpointPreset;

    use super::*;
    use crate::client::FailureKind;

    fn presets() -> Vec<LocalEndpointPreset> {
        LocalEndpointKind::ALL
            .into_iter()
            .map(|kind| LocalEndpointPreset {
                kind,
                name: kind.name().to_owned(),
                default_base_url: kind.default_base_url().map(str::to_owned),
            })
            .collect()
    }

    fn state(kind: Option<LocalEndpointKind>, base_url: Option<&str>) -> LocalEndpointState {
        let config = LocalEndpointConfig {
            kind,
            base_url: base_url.map(str::to_owned),
        };
        let (resolved, error) = match config.resolved_base_url() {
            Ok(url) => (url, None),
            Err(error) => (None, Some(error)),
        };
        LocalEndpointState {
            config,
            base_url: resolved,
            has_key: false,
            key_reference: None,
            error,
            presets: presets(),
        }
    }

    fn loaded() -> LocalModelsSettings {
        let mut model = LocalModelsSettings::new();
        model.set_online(true);
        assert_eq!(model.update(Event::Opened), vec![Effect::LoadLocalModels]);
        model.update(Event::Loaded(state(None, None)));
        model
    }

    fn input(model: &mut LocalModelsSettings, input: LocalModelsInput) -> Vec<Effect> {
        model.update(Event::Input(input))
    }

    fn kind(id: &str) -> LocalModelsInput {
        LocalModelsInput::SetKind {
            kind: id.to_owned(),
        }
    }

    fn url(text: &str) -> LocalModelsInput {
        LocalModelsInput::SetBaseUrl {
            text: text.to_owned(),
        }
    }

    #[test]
    fn a_fresh_section_is_off_and_lists_the_presets() {
        let view = loaded().view();
        assert_eq!(view.title, "Local models");
        assert_eq!(view.status, "Off");
        assert_eq!(view.tone, Tone::Neutral);
        let labels: Vec<_> = view.kinds.iter().map(|k| k.label.as_str()).collect();
        assert_eq!(labels, ["Off", "Ollama", "LM Studio", "Custom"]);
        assert!(view.kinds[0].selected);
        assert!(!view.show_endpoint && !view.dirty && !view.can_save && !view.can_test);
    }

    #[test]
    fn a_preset_shows_its_url_read_only_until_it_is_overridden() {
        let mut model = loaded();
        input(&mut model, kind("ollama"));
        let view = model.view();
        assert!(view.show_endpoint && view.dirty && view.can_save && view.can_test);
        assert_eq!(view.base_url, "http://localhost:11434/v1");
        assert!(!view.base_url_editable && view.can_override_url && !view.can_reset_url);

        input(&mut model, LocalModelsInput::EditUrl);
        let view = model.view();
        assert!(view.base_url_editable && !view.can_override_url && view.can_reset_url);
        assert_eq!(
            view.base_url, "",
            "open for typing, the default is the hint"
        );
        assert_eq!(view.base_url_placeholder, "http://localhost:11434/v1");

        input(&mut model, url(" http://gpu:11434/v1/ "));
        assert_eq!(model.view().base_url, "http://gpu:11434/v1/");
        let effects = input(&mut model, LocalModelsInput::Save);
        assert_eq!(
            effects,
            vec![Effect::SaveLocalModels {
                update: LocalEndpointUpdate {
                    config: Some(LocalEndpointConfig {
                        kind: Some(LocalEndpointKind::Ollama),
                        base_url: Some("http://gpu:11434/v1/".to_owned()),
                    }),
                    key: None,
                },
            }]
        );
        assert!(model.view().busy);

        // The override is an override until it is dropped.
        input(&mut model, LocalModelsInput::ResetUrl);
        let view = model.view();
        assert!(!view.base_url_editable);
        assert_eq!(view.base_url, "http://localhost:11434/v1");
    }

    #[test]
    fn switching_presets_keeps_a_typed_override() {
        let mut model = loaded();
        input(&mut model, kind("lm_studio"));
        input(&mut model, url("http://gpu:1234/v1"));
        input(&mut model, kind("custom"));
        let view = model.view();
        assert_eq!(view.base_url, "http://gpu:1234/v1");
        assert!(view.base_url_editable && !view.can_override_url && !view.can_reset_url);
        input(&mut model, kind("off"));
        input(&mut model, kind("lm_studio"));
        let view = model.view();
        assert_eq!(view.base_url, "http://gpu:1234/v1");
        assert!(view.base_url_editable && view.can_reset_url);
    }

    #[test]
    fn a_custom_endpoint_needs_a_valid_url_and_says_so() {
        let mut model = loaded();
        input(&mut model, kind("custom"));
        let view = model.view();
        assert_eq!(
            view.base_url_placeholder,
            "Required, e.g. http://localhost:8080/v1"
        );
        assert_eq!(
            view.url_error.as_deref(),
            Some("A custom endpoint needs a base URL")
        );
        assert!(!view.can_save && !view.can_test);
        assert!(input(&mut model, LocalModelsInput::Save).is_empty());
        assert!(input(&mut model, LocalModelsInput::Test).is_empty());

        input(&mut model, url("localhost:8080"));
        let view = model.view();
        assert!(
            view.url_error
                .as_deref()
                .is_some_and(|e| e.starts_with("The base URL must start with https://"))
        );
        assert!(!view.can_save);

        input(&mut model, url("https://llm.example/v1"));
        let view = model.view();
        assert_eq!(view.url_error, None);
        assert!(view.can_save && view.can_test);
    }

    #[test]
    fn save_is_off_when_nothing_changed_and_while_offline() {
        let mut model = LocalModelsSettings::new();
        model.set_online(true);
        model.update(Event::Loaded(state(Some(LocalEndpointKind::Ollama), None)));
        let view = model.view();
        assert_eq!(view.status, "Using Ollama at http://localhost:11434/v1");
        assert_eq!(view.tone, Tone::Success);
        assert!(!view.dirty && !view.can_save && view.can_test);

        input(&mut model, kind("lm_studio"));
        assert!(model.view().can_save);
        input(&mut model, LocalModelsInput::Revert);
        assert!(!model.view().dirty);

        input(&mut model, kind("lm_studio"));
        model.set_online(false);
        let view = model.view();
        assert!(!view.can_save && !view.can_test);
        assert_eq!(view.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert!(input(&mut model, LocalModelsInput::Save).is_empty());
    }

    #[test]
    fn a_saved_endpoint_refreshes_the_agent_list() {
        let mut model = loaded();
        input(&mut model, kind("ollama"));
        input(&mut model, LocalModelsInput::Save);
        let effects = model.update(Event::Saved(state(Some(LocalEndpointKind::Ollama), None)));
        assert_eq!(effects, vec![Effect::LoadAgents]);
        let view = model.view();
        assert!(!view.busy && !view.dirty);
    }

    #[test]
    fn a_broken_saved_endpoint_says_why() {
        let mut model = LocalModelsSettings::new();
        model.set_online(true);
        model.update(Event::Loaded(state(
            Some(LocalEndpointKind::Custom),
            Some("nope"),
        )));
        let view = model.view();
        assert_eq!(view.tone, Tone::Danger);
        assert!(view.status.starts_with("The base URL must start with"));
    }

    #[test]
    fn a_key_is_sent_once_cleared_from_the_field_and_never_printed() {
        let mut model = loaded();
        input(&mut model, kind("ollama"));
        assert!(
            input(&mut model, LocalModelsInput::SaveKey).is_empty(),
            "no key typed"
        );
        let typed = LocalModelsInput::SetKey {
            text: "sk-secret".to_owned(),
        };
        assert!(!format!("{typed:?}").contains("sk-secret"));
        input(&mut model, typed);
        assert!(model.view().can_save_key);
        assert_eq!(model.view().key, "sk-secret");
        assert!(!format!("{model:?}").contains("sk-secret"));
        assert!(!format!("{:?}", model.view()).contains("sk-secret"));

        let effects = input(&mut model, LocalModelsInput::SaveKey);
        assert_eq!(
            effects,
            vec![Effect::SaveLocalModels {
                update: LocalEndpointUpdate {
                    config: None,
                    key: Some(LocalEndpointKey {
                        key: Some("sk-secret".to_owned())
                    }),
                },
            }]
        );
        assert!(!format!("{effects:?}").contains("sk-secret"));
        assert_eq!(model.view().key, "");

        let mut saved = state(Some(LocalEndpointKind::Ollama), None);
        saved.has_key = true;
        model.update(Event::Saved(saved));
        let view = model.view();
        assert_eq!(view.key_status, "A key is saved in the Keychain");
        assert!(view.can_clear_key);
        assert_eq!(
            input(&mut model, LocalModelsInput::ClearKey),
            vec![Effect::SaveLocalModels {
                update: LocalEndpointUpdate {
                    config: None,
                    key: Some(LocalEndpointKey { key: None }),
                },
            }]
        );
    }

    #[test]
    fn test_sends_the_draft_shows_progress_and_counts_the_models() {
        let mut model = loaded();
        input(&mut model, kind("ollama"));
        let effects = input(&mut model, LocalModelsInput::Test);
        assert_eq!(
            effects,
            vec![Effect::TestLocalModels {
                config: LocalEndpointConfig {
                    kind: Some(LocalEndpointKind::Ollama),
                    base_url: None,
                }
            }]
        );
        let view = model.view();
        assert!(view.testing && !view.can_test && view.test.is_none());
        assert!(view.progress.is_some());

        model.update(Event::Tested(LocalModelsTest {
            base_url: Some("http://localhost:11434/v1".to_owned()),
            models: vec!["llama3.2".to_owned(), "qwen3-coder".to_owned()],
            error: None,
            elapsed_ms: 240,
        }));
        let view = model.view();
        assert!(!view.testing);
        assert_eq!(
            view.test,
            Some(LocalModelsTestView {
                ok: true,
                text: "2 models found".to_owned(),
                models: Some("llama3.2, qwen3-coder".to_owned()),
                detail: "http://localhost:11434/v1, 0.2 s".to_owned(),
            })
        );
    }

    #[test]
    fn the_test_line_handles_one_none_and_an_error() {
        let one = test_view(&LocalModelsTest {
            models: vec!["llama3.2".to_owned()],
            ..LocalModelsTest::default()
        });
        assert_eq!(one.text, "1 model found");
        let none = test_view(&LocalModelsTest::default());
        assert_eq!((none.ok, none.text.as_str()), (false, "No models found"));
        let error = test_view(&LocalModelsTest {
            error: Some("nothing is listening at http://localhost:11434/v1".to_owned()),
            ..LocalModelsTest::default()
        });
        assert!(!error.ok);
        assert_eq!(
            error.text,
            "Nothing is listening at http://localhost:11434/v1"
        );
    }

    #[test]
    fn a_failed_call_shows_as_a_failed_test() {
        let mut model = loaded();
        input(&mut model, kind("ollama"));
        input(&mut model, LocalModelsInput::Test);
        model.update(Event::TestFailed(ClientFailure::new(
            FailureKind::Invalid,
            "the daemon said no",
        )));
        let view = model.view();
        assert!(!view.testing);
        assert_eq!(
            view.test.map(|t| (t.ok, t.text)),
            Some((false, "The daemon said no".to_owned()))
        );
    }

    #[test]
    fn editing_the_draft_clears_a_stale_test_and_drops_a_late_answer() {
        let mut model = loaded();
        input(&mut model, kind("ollama"));
        input(&mut model, LocalModelsInput::Test);
        model.update(Event::Tested(LocalModelsTest {
            models: vec!["a".to_owned()],
            ..LocalModelsTest::default()
        }));
        assert!(model.view().test.is_some());
        input(&mut model, kind("lm_studio"));
        assert!(model.view().test.is_none(), "a draft edit clears it");

        // A test still running when the draft changes: its answer is about another endpoint.
        input(&mut model, LocalModelsInput::Test);
        input(&mut model, url("http://gpu:1234/v1"));
        assert!(!model.view().testing);
        model.update(Event::Tested(LocalModelsTest {
            models: vec!["b".to_owned()],
            ..LocalModelsTest::default()
        }));
        assert!(model.view().test.is_none());
    }
}
