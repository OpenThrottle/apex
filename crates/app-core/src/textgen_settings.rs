//! Settings › Models › Background text (plan 01a23a7f): which generator writes chat titles,
//! branch names and commit and pull request text, a test button, API keys, and the recent
//! generations. A sub-model of the settings screen, like [`crate::worktree_settings`].
//!
//! The choice is edited as a draft and saved with "Save"; a key is saved on its own ("Save key")
//! and never shown again, only whether one is saved. "Test" generates one title with the draft, so
//! a choice can be tried before it is saved.

use ot_client::domain::{AgentStatus, MAX_COMMIT_INSTRUCTIONS, MAX_TITLE_STYLE};
use ot_client::{TextGenConfig, TextGenKey, TextGenMode, TextGenState, TextGenTest, TextGenUpdate};

use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;

/// What the section is for, under its title.
const EXPLANATION: &str = "A small, fast model names new chats after their first reply, names the branches of runs and new chats, and drafts the OT Loop's squash commit and pull request. If it is off or fails, titles come from the first prompt and branches from the plan title, as before.";

/// What the user did in the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextGenInput {
    /// Read it again.
    Refresh,
    /// A mode was picked: `off`, `automatic`, `agent` or `api`.
    SetMode {
        mode: String,
    },
    /// An agent was picked (its driver id).
    SetDriver {
        driver: String,
    },
    /// A provider was picked (its id).
    SetProvider {
        provider: String,
    },
    SetBaseUrl {
        text: String,
    },
    SetModel {
        text: String,
    },
    /// The title style field changed (blank is none).
    SetTitleStyle {
        text: String,
    },
    /// The commit and pull request instructions field changed (blank is none).
    SetCommitInstructions {
        text: String,
    },
    /// The API key field changed.
    SetKey {
        text: String,
    },
    /// Save the draft choice.
    Save,
    /// Put the draft back as saved.
    Revert,
    /// Save the typed key for the selected provider.
    SaveKey,
    /// Delete the selected provider's saved key.
    ClearKey,
    /// Generate one title with the draft.
    Test,
}

/// What can happen to the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The Agents page was opened or refreshed.
    Opened,
    Input(TextGenInput),
    Loaded(TextGenState),
    LoadFailed(ClientFailure),
    /// A save (choice or key) came back.
    Saved(TextGenState),
    SaveFailed(ClientFailure),
    Tested(TextGenTest),
    TestFailed(ClientFailure),
}

/// One choice in a picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextGenChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// One recent generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextGenRowView {
    /// "Chat title", "Branch name", "Commit message" or "Pull request".
    pub kind_label: String,
    /// `claude · haiku`.
    pub generator: String,
    pub at_ms: i64,
    /// "1.2 s".
    pub elapsed: String,
    /// The text, or why it failed.
    pub text: String,
    pub ok: bool,
}

/// The outcome of the last test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextGenTestView {
    pub ok: bool,
    /// The generated title, or why there is none.
    pub text: String,
    /// "claude · haiku, 1.2 s".
    pub detail: String,
}

/// The section, ready to draw. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextGenSettingsView {
    pub title: String,
    pub explanation: String,
    pub loaded: bool,
    /// "Off", "Automatic", "Agent CLI", "API".
    pub modes: Vec<TextGenChoiceView>,
    /// The agent picker is shown (mode `agent`).
    pub show_driver: bool,
    pub drivers: Vec<TextGenChoiceView>,
    /// The provider, base URL and key fields are shown (mode `api`).
    pub show_provider: bool,
    pub providers: Vec<TextGenChoiceView>,
    pub base_url: String,
    /// The provider's own URL, or "Required, e.g. http://localhost:11434/v1".
    pub base_url_placeholder: String,
    /// The model field is shown (modes `agent` and `api`).
    pub show_model: bool,
    pub model: String,
    /// The default model, or "Required".
    pub model_placeholder: String,
    /// How generated thread titles read, for every project that has no style of its own.
    pub title_style: String,
    /// The most characters it may have.
    pub title_style_max: u32,
    /// What generated commit messages and pull request text should follow, for every project that
    /// has no instructions of its own.
    pub commit_instructions: String,
    /// The most characters they may have.
    pub commit_instructions_max: u32,
    /// The typed, unsaved key; never a saved one.
    pub key: String,
    /// "A key is saved in the Keychain", "No key saved", or "No key needed".
    pub key_status: String,
    pub can_save_key: bool,
    pub can_clear_key: bool,
    /// "Using claude · haiku", "Off", or what is wrong.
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
    pub test: Option<TextGenTestView>,
    pub recent_title: String,
    pub recent: Vec<TextGenRowView>,
    pub recent_empty: String,
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct TextGenSettings {
    online: bool,
    state: Option<TextGenState>,
    draft: TextGenConfig,
    key: String,
    loading: bool,
    busy: bool,
    testing: bool,
    test: Option<TextGenTest>,
    error: Option<String>,
}

fn mode_id(mode: TextGenMode) -> &'static str {
    match mode {
        TextGenMode::Off => "off",
        TextGenMode::Automatic => "automatic",
        TextGenMode::Agent => "agent",
        TextGenMode::Api => "api",
    }
}

fn mode_label(mode: TextGenMode) -> &'static str {
    match mode {
        TextGenMode::Off => "Off",
        TextGenMode::Automatic => "Automatic",
        TextGenMode::Agent => "Agent CLI",
        TextGenMode::Api => "API",
    }
}

fn kind_label(kind: &str) -> String {
    match kind {
        "title" => "Chat title",
        "branch_name" => "Branch name",
        "commit_message" => "Commit message",
        "pull_request" => "Pull request",
        "issue" => "Issue draft",
        other => other,
    }
    .to_owned()
}

fn seconds(ms: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let secs = ms as f64 / 1000.0;
    format!("{secs:.1} s")
}

/// `Some(text)` unless it is blank.
fn some(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Two configs compared as saved: blank text is the same as none.
fn same(a: &TextGenConfig, b: &TextGenConfig) -> bool {
    let norm = |c: &TextGenConfig| {
        (
            c.mode,
            c.driver.as_deref().and_then(some),
            c.provider.as_deref().and_then(some),
            c.base_url.as_deref().and_then(some),
            c.model.as_deref().and_then(some),
            c.title_style.as_deref().and_then(some),
            c.commit_instructions.as_deref().and_then(some),
        )
    };
    norm(a) == norm(b)
}

impl TextGenSettings {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The key typed and not saved yet.
    pub(crate) fn typed_key(&self) -> &str {
        &self.key
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.busy = false;
            self.testing = false;
        }
    }

    fn saved(&self) -> TextGenConfig {
        self.state
            .as_ref()
            .map(|s| s.config.clone())
            .unwrap_or_default()
    }

    fn provider_id(&self) -> Option<String> {
        self.draft.provider.clone().or_else(|| {
            self.state
                .as_ref()
                .and_then(|s| s.providers.first().map(|p| p.id.clone()))
        })
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => {
                self.loading = true;
                vec![Effect::LoadTextGen]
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
                self.state = Some(state);
                Vec::new()
            }
            Event::SaveFailed(failure) => {
                self.busy = false;
                self.error = Some(failure.message);
                Vec::new()
            }
            Event::Tested(test) => {
                self.testing = false;
                self.test = Some(test);
                vec![Effect::LoadTextGen]
            }
            Event::TestFailed(failure) => {
                self.testing = false;
                self.test = Some(TextGenTest {
                    error: Some(failure.message),
                    ..TextGenTest::default()
                });
                Vec::new()
            }
            Event::Input(input) => self.input(input),
        }
    }

    fn input(&mut self, input: TextGenInput) -> Vec<Effect> {
        match input {
            TextGenInput::Refresh => return self.update(Event::Opened),
            TextGenInput::SetMode { mode } => {
                self.draft.mode = match mode.as_str() {
                    "off" => TextGenMode::Off,
                    "agent" => TextGenMode::Agent,
                    "api" => TextGenMode::Api,
                    _ => TextGenMode::Automatic,
                };
                if self.draft.mode == TextGenMode::Api && self.draft.provider.is_none() {
                    self.draft.provider = self.provider_id();
                }
            }
            TextGenInput::SetDriver { driver } => self.draft.driver = some(&driver),
            TextGenInput::SetProvider { provider } => {
                if self.draft.provider.as_deref() != Some(provider.as_str()) {
                    self.key.clear();
                }
                self.draft.provider = some(&provider);
            }
            TextGenInput::SetBaseUrl { text } => self.draft.base_url = some(&text),
            TextGenInput::SetModel { text } => self.draft.model = some(&text),
            TextGenInput::SetTitleStyle { text } => {
                self.draft.title_style =
                    some(&text.chars().take(MAX_TITLE_STYLE).collect::<String>());
            }
            TextGenInput::SetCommitInstructions { text } => {
                self.draft.commit_instructions = some(
                    &text
                        .chars()
                        .take(MAX_COMMIT_INSTRUCTIONS)
                        .collect::<String>(),
                );
            }
            TextGenInput::SetKey { text } => self.key = text,
            TextGenInput::Revert => {
                self.draft = self.saved();
                self.error = None;
            }
            TextGenInput::Save => {
                if !self.can_act() {
                    return Vec::new();
                }
                self.busy = true;
                self.error = None;
                return vec![Effect::SaveTextGen {
                    update: TextGenUpdate {
                        config: Some(self.draft.clone()),
                        key: None,
                    },
                }];
            }
            TextGenInput::SaveKey | TextGenInput::ClearKey => {
                let Some(provider) = self.provider_id() else {
                    return Vec::new();
                };
                let key = match input {
                    TextGenInput::SaveKey => match some(&self.key) {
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
                self.key.clear();
                return vec![Effect::SaveTextGen {
                    update: TextGenUpdate {
                        config: None,
                        key: Some(TextGenKey { provider, key }),
                    },
                }];
            }
            TextGenInput::Test => {
                if !self.online || self.testing {
                    return Vec::new();
                }
                self.testing = true;
                self.test = None;
                return vec![Effect::TestTextGen {
                    config: self.draft.clone(),
                }];
            }
        }
        Vec::new()
    }

    fn can_act(&self) -> bool {
        self.online && self.state.is_some() && !self.busy
    }

    /// The section; `agents` fills the agent picker.
    #[must_use]
    pub fn view(&self, agents: &[AgentStatus]) -> TextGenSettingsView {
        let draft = &self.draft;
        let state = self.state.clone().unwrap_or_default();
        let provider_id = self.provider_id();
        let provider = state
            .providers
            .iter()
            .find(|p| Some(&p.id) == provider_id.as_ref());
        let modes = [
            TextGenMode::Automatic,
            TextGenMode::Agent,
            TextGenMode::Api,
            TextGenMode::Off,
        ]
        .into_iter()
        .map(|mode| TextGenChoiceView {
            id: mode_id(mode).to_owned(),
            label: mode_label(mode).to_owned(),
            selected: draft.mode == mode,
        })
        .collect();
        let drivers = agents
            .iter()
            .map(|agent| TextGenChoiceView {
                id: agent.id.clone(),
                label: if agent.installed {
                    agent.name.clone()
                } else {
                    format!("{} (not installed)", agent.name)
                },
                selected: draft.driver.as_deref() == Some(agent.id.as_str()),
            })
            .collect();
        let providers = state
            .providers
            .iter()
            .map(|p| TextGenChoiceView {
                id: p.id.clone(),
                label: p.name.clone(),
                selected: Some(&p.id) == provider_id.as_ref(),
            })
            .collect();
        let (model_placeholder, base_url_placeholder) = match draft.mode {
            TextGenMode::Api => (
                provider
                    .and_then(|p| p.default_model.clone())
                    .unwrap_or_else(|| "Required".to_owned()),
                provider
                    .and_then(|p| p.default_base_url.clone())
                    .unwrap_or_else(|| "Required, e.g. http://localhost:11434/v1".to_owned()),
            ),
            _ => ("The agent's fast model".to_owned(), String::new()),
        };
        let key_status = match provider {
            Some(p) => match &p.key_reference {
                Some(reference) => format!("Read from 1Password: {reference}"),
                None if p.has_key => "A key is saved in the Keychain".to_owned(),
                None if !p.needs_key => "No key needed; one is sent if saved".to_owned(),
                None => "No key saved".to_owned(),
            },
            None => "No key saved".to_owned(),
        };
        let dirty = !same(draft, &state.config);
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
        } else if state.config.mode == TextGenMode::Off {
            ("Off".to_owned(), Tone::Neutral)
        } else if let Some(active) = &state.active {
            (format!("Using {active}"), Tone::Success)
        } else {
            (
                state
                    .error
                    .clone()
                    .unwrap_or_else(|| "Not set up yet".to_owned()),
                Tone::Danger,
            )
        };
        let disabled_reason = (!self.online).then(|| OFFLINE_REASON.to_owned());
        let can_act = self.can_act();
        TextGenSettingsView {
            title: "Background text".to_owned(),
            explanation: EXPLANATION.to_owned(),
            loaded: self.state.is_some(),
            modes,
            show_driver: draft.mode == TextGenMode::Agent,
            drivers,
            show_provider: draft.mode == TextGenMode::Api,
            providers,
            base_url: draft.base_url.clone().unwrap_or_default(),
            base_url_placeholder,
            show_model: matches!(draft.mode, TextGenMode::Agent | TextGenMode::Api),
            model: draft.model.clone().unwrap_or_default(),
            model_placeholder,
            title_style: draft.title_style.clone().unwrap_or_default(),
            title_style_max: u32::try_from(MAX_TITLE_STYLE).unwrap_or(300),
            commit_instructions: draft.commit_instructions.clone().unwrap_or_default(),
            commit_instructions_max: u32::try_from(MAX_COMMIT_INSTRUCTIONS).unwrap_or(1000),
            key: self.key.clone(),
            key_status,
            can_save_key: can_act && some(&self.key).is_some(),
            can_clear_key: can_act && provider.is_some_and(|p| p.has_key),
            status,
            tone,
            dirty,
            can_save: can_act && dirty,
            can_test: self.online && !self.testing && draft.mode != TextGenMode::Off,
            disabled_reason,
            busy: self.busy,
            testing: self.testing,
            test: self.test.as_ref().map(|test| TextGenTestView {
                ok: test.output.is_some(),
                text: test
                    .output
                    .clone()
                    .or_else(|| test.error.clone())
                    .unwrap_or_default(),
                detail: if test.generator.is_empty() {
                    String::new()
                } else {
                    format!("{}, {}", test.generator, seconds(test.elapsed_ms))
                },
            }),
            recent_title: "Recent generations".to_owned(),
            recent: state
                .recent
                .iter()
                .map(|g| TextGenRowView {
                    kind_label: kind_label(&g.kind),
                    generator: g.generator.clone(),
                    at_ms: g.at,
                    elapsed: seconds(g.elapsed_ms),
                    text: g
                        .output
                        .clone()
                        .or_else(|| g.error.clone())
                        .unwrap_or_default(),
                    ok: g.output.is_some(),
                })
                .collect(),
            recent_empty: "Nothing generated since the daemon started.".to_owned(),
            error: self.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_client::{TextGenProvider, TextGeneration};

    fn state(config: TextGenConfig, active: Option<&str>) -> TextGenState {
        TextGenState {
            config,
            active: active.map(str::to_owned),
            error: None,
            providers: vec![
                TextGenProvider {
                    id: "open_ai".to_owned(),
                    name: "OpenAI".to_owned(),
                    has_key: false,
                    key_reference: None,
                    needs_key: true,
                    default_base_url: Some("https://api.openai.com/v1".to_owned()),
                    default_model: None,
                },
                TextGenProvider {
                    id: "compatible".to_owned(),
                    name: "OpenAI-compatible".to_owned(),
                    has_key: true,
                    key_reference: None,
                    needs_key: false,
                    default_base_url: None,
                    default_model: None,
                },
            ],
            recent: vec![TextGeneration {
                kind: "title".to_owned(),
                generator: "claude · haiku".to_owned(),
                at: 1,
                elapsed_ms: 1_200,
                output: Some("Daemon start-up".to_owned()),
                error: None,
            }],
        }
    }

    fn loaded() -> TextGenSettings {
        let mut model = TextGenSettings::new();
        model.set_online(true);
        assert_eq!(model.update(Event::Opened), vec![Effect::LoadTextGen]);
        model.update(Event::Loaded(state(
            TextGenConfig::default(),
            Some("claude · haiku"),
        )));
        model
    }

    #[test]
    fn a_loaded_section_shows_what_is_in_use_and_the_recent_generations() {
        let view = loaded().view(&[]);
        assert_eq!(view.status, "Using claude · haiku");
        assert_eq!(view.tone, Tone::Success);
        assert!(view.modes.iter().any(|m| m.id == "automatic" && m.selected));
        assert!(!view.show_provider && !view.show_model && !view.dirty && !view.can_save);
        assert_eq!(view.recent.len(), 1);
        assert_eq!(view.recent[0].kind_label, "Chat title");
        assert_eq!(view.recent[0].elapsed, "1.2 s");
    }

    #[test]
    fn editing_the_draft_makes_it_saveable_and_save_sends_it() {
        let mut model = loaded();
        model.update(Event::Input(TextGenInput::SetMode {
            mode: "api".to_owned(),
        }));
        model.update(Event::Input(TextGenInput::SetModel {
            text: " small ".to_owned(),
        }));
        let view = model.view(&[]);
        assert!(view.show_provider && view.show_model && view.dirty && view.can_save);
        assert_eq!(view.model, "small");
        assert!(
            view.providers
                .iter()
                .any(|p| p.id == "open_ai" && p.selected)
        );
        assert_eq!(view.key_status, "No key saved");
        let effects = model.update(Event::Input(TextGenInput::Save));
        assert_eq!(
            effects,
            vec![Effect::SaveTextGen {
                update: TextGenUpdate {
                    config: Some(TextGenConfig {
                        mode: TextGenMode::Api,
                        provider: Some("open_ai".to_owned()),
                        model: Some("small".to_owned()),
                        ..TextGenConfig::default()
                    }),
                    key: None,
                },
            }]
        );
        assert!(model.view(&[]).busy);
    }

    #[test]
    fn a_key_is_sent_once_and_cleared_from_the_field() {
        let mut model = loaded();
        model.update(Event::Input(TextGenInput::SetMode {
            mode: "api".to_owned(),
        }));
        assert!(
            model.update(Event::Input(TextGenInput::SaveKey)).is_empty(),
            "no key typed"
        );
        model.update(Event::Input(TextGenInput::SetKey {
            text: "sk-1".to_owned(),
        }));
        assert!(model.view(&[]).can_save_key);
        let effects = model.update(Event::Input(TextGenInput::SaveKey));
        assert_eq!(
            effects,
            vec![Effect::SaveTextGen {
                update: TextGenUpdate {
                    config: None,
                    key: Some(TextGenKey {
                        provider: "open_ai".to_owned(),
                        key: Some("sk-1".to_owned()),
                    }),
                },
            }]
        );
        assert_eq!(model.view(&[]).key, "");
    }

    #[test]
    fn test_sends_the_draft_and_shows_the_outcome() {
        let mut model = loaded();
        let effects = model.update(Event::Input(TextGenInput::Test));
        assert_eq!(
            effects,
            vec![Effect::TestTextGen {
                config: TextGenConfig::default()
            }]
        );
        assert!(model.view(&[]).testing);
        model.update(Event::Tested(TextGenTest {
            generator: "claude · haiku".to_owned(),
            output: Some("Data folder move".to_owned()),
            error: None,
            elapsed_ms: 900,
        }));
        let test = model.view(&[]).test;
        assert_eq!(
            test,
            Some(TextGenTestView {
                ok: true,
                text: "Data folder move".to_owned(),
                detail: "claude · haiku, 0.9 s".to_owned(),
            })
        );
    }

    #[test]
    fn offline_nothing_can_be_changed() {
        let mut model = loaded();
        model.set_online(false);
        let view = model.view(&[]);
        assert!(!view.can_save && !view.can_test);
        assert_eq!(view.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert!(model.update(Event::Input(TextGenInput::Save)).is_empty());
    }

    #[test]
    fn a_broken_choice_says_why() {
        let mut model = TextGenSettings::new();
        model.set_online(true);
        let mut broken = state(
            TextGenConfig {
                mode: TextGenMode::Api,
                provider: Some("open_ai".to_owned()),
                ..TextGenConfig::default()
            },
            None,
        );
        broken.error = Some("no OpenAI API key is saved".to_owned());
        model.update(Event::Loaded(broken));
        let view = model.view(&[]);
        assert_eq!(view.status, "no OpenAI API key is saved");
        assert_eq!(view.tone, Tone::Danger);
    }
}
