//! Settings › Secrets (plan 01a2c5bb): how `otd` signs in to 1Password, whether that works, and the
//! credentials saved as `op://` references. A sub-model of the settings screen, built like
//! [`crate::devices_settings`].
//!
//! It also holds what every credential field shares. [`credential_field`] says how a field looks
//! for what is typed in it, and [`SecretsSettings::hold`] keeps back a save whose reference was not
//! checked yet: it is checked first, then the save goes on by itself. When 1Password cannot be
//! reached the save is dropped and the field offers it again as "Save anyway".
//!
//! A reference says where a secret is and is not one, so it is kept and shown. A 1Password token
//! only passes through: it is in no state and in no `Debug` output.

use std::collections::BTreeMap;
use std::fmt;

use ot_client::domain::secret_reference::check_reference;
/// Whether a credential's text is meant as a 1Password reference.
pub use ot_client::domain::secret_reference::is_reference;
use ot_client::{
    OnePasswordConfig, OnePasswordMode, OnePasswordStatus, OnePasswordToken,
    OnePasswordTokenSource, OnePasswordUpdate, SecretCheck, SecretCheckProblem, SecretField,
    SecretReferenceUse,
};

use crate::Intent;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::issue_settings::IssueSettingsInput;
use crate::mcp_settings::McpInput;
use crate::source_control::SourceControlInput;

const READ_ONLY_REASON: &str = "This can only be changed on the computer OpenThrottle runs on";

const MODES: [OnePasswordMode; 3] = [
    OnePasswordMode::DesktopApp,
    OnePasswordMode::ServiceAccount,
    OnePasswordMode::Connect,
];

/// What the user can do on the page, or in a credential field.
#[derive(Clone, PartialEq, Eq)]
pub enum SecretsInput {
    /// The page was shown.
    Open,
    /// "Refresh": forget every value read from 1Password.
    Refresh,
    /// A way to sign in was picked, by [`SecretsModeView::id`].
    ModeChosen { id: String },
    /// The desktop app's account was typed; empty is the app's own choice.
    AccountCommitted { text: String },
    /// The Connect server's address was typed.
    HostCommitted { text: String },
    /// "Save token", for the way to sign in on show.
    TokenSubmitted { token: String },
    /// "Delete token".
    TokenCleared,
    /// "Check" beside a reference.
    Check { reference: String },
}

// By hand so a token never prints.
impl fmt::Debug for SecretsInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open => f.write_str("Open"),
            Self::Refresh => f.write_str("Refresh"),
            Self::ModeChosen { id } => f.debug_struct("ModeChosen").field("id", id).finish(),
            Self::AccountCommitted { text } => f
                .debug_struct("AccountCommitted")
                .field("text", text)
                .finish(),
            // An address may be typed with a password in it.
            Self::HostCommitted { .. } => f.write_str("HostCommitted(<hidden>)"),
            Self::TokenSubmitted { .. } => f.write_str("TokenSubmitted(<hidden>)"),
            Self::TokenCleared => f.write_str("TokenCleared"),
            Self::Check { reference } => f
                .debug_struct("Check")
                .field("reference", reference)
                .finish(),
        }
    }
}

/// What can happen to the page and to the fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(SecretsInput),
    Loaded(OnePasswordStatus),
    LoadFailed(ClientFailure),
    /// A change or a refresh came back.
    Saved(OnePasswordStatus),
    SaveFailed(ClientFailure),
    Checked {
        reference: String,
        result: Result<SecretCheck, ClientFailure>,
    },
}

/// One line of "Status".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretsStatusRowView {
    pub id: String,
    pub label: String,
    /// What was found, or what to do about what is wrong.
    pub description: String,
    pub status_label: String,
    pub status_tone: Tone,
}

/// A way to sign in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretsModeView {
    /// What [`SecretsInput::ModeChosen`] takes.
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// A text field of the way to sign in on show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretsTextView {
    pub label: String,
    pub description: String,
    pub value: String,
    pub placeholder: String,
}

/// The token of the way to sign in on show. Write-only: a saved one never comes back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretsTokenView {
    pub label: String,
    pub description: String,
    pub placeholder: String,
    pub save_label: String,
    pub clear_label: String,
    pub can_clear: bool,
}

/// A credential saved as a reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretsUseView {
    /// "github, Authorization", "Bitbucket, bitbucket.org".
    pub label: String,
    /// "MCP server", "Issue tracker, only in apex".
    pub place: String,
    pub reference: String,
    /// Its Check button and how the last check went.
    pub field: CredentialFieldView,
}

/// How the last check of a reference went, for [`credential_field`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialCheckView {
    pub reference: String,
    pub checking: bool,
    pub message: String,
    pub tone: Tone,
    /// It was refused: it cannot be saved as it is.
    pub refused: bool,
    /// 1Password could not be reached: it can be saved unchecked.
    pub unreachable: bool,
}

/// How a credential field looks for the text in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CredentialFieldView {
    /// The text is a 1Password reference: shown as it is, with a Check button.
    pub reference: bool,
    /// "Check", or "Checking…".
    pub check_label: String,
    pub can_check: bool,
    /// A check runs: the field is not to be changed meanwhile.
    pub checking: bool,
    /// What is wrong with the reference, or that it can be read.
    pub message: Option<String>,
    pub tone: Tone,
    /// It cannot be saved as it is.
    pub blocks_save: bool,
    /// Saving it now saves it unchecked, which the button has to say ([`save_label`]).
    pub save_anyway: bool,
}

/// How a credential field looks with `text` in it, after the `checks` so far.
#[must_use]
pub fn credential_field(text: &str, checks: &[CredentialCheckView]) -> CredentialFieldView {
    if !is_reference(text) {
        return CredentialFieldView::default();
    }
    let mut view = CredentialFieldView {
        reference: true,
        check_label: "Check".to_owned(),
        ..CredentialFieldView::default()
    };
    let reference = match check_reference(text) {
        Ok(reference) => reference,
        Err(err) => {
            view.message = Some(err.to_string());
            view.tone = Tone::Danger;
            view.blocks_save = true;
            return view;
        }
    };
    view.can_check = true;
    if let Some(check) = checks.iter().find(|check| check.reference == reference) {
        view.checking = check.checking;
        view.can_check = !check.checking;
        view.blocks_save = check.checking || check.refused;
        view.save_anyway = check.unreachable;
        view.message = Some(check.message.clone());
        view.tone = check.tone;
        if check.checking {
            view.check_label = "Checking…".to_owned();
        }
    }
    view
}

/// What a save button says: `label`, or "`label` anyway" when one of its `fields` would be saved
/// unchecked.
#[must_use]
pub fn save_label(label: &str, fields: &[CredentialFieldView]) -> String {
    if fields.iter().any(|field| field.save_anyway) {
        format!("{label} anyway")
    } else {
        label.to_owned()
    }
}

/// The page, ready to draw. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretsSettingsView {
    pub explanation: String,
    pub status_heading: String,
    pub status: Vec<SecretsStatusRowView>,
    pub refresh_label: String,
    pub refresh_description: String,
    pub can_refresh: bool,
    pub sign_in_heading: String,
    pub modes: Vec<SecretsModeView>,
    /// What the one on show needs.
    pub mode_description: String,
    /// Why the choice has no effect: `otd`'s environment decides it.
    pub environment_note: Option<String>,
    pub account: Option<SecretsTextView>,
    pub host: Option<SecretsTextView>,
    pub token: Option<SecretsTokenView>,
    pub uses_heading: String,
    pub uses: Vec<SecretsUseView>,
    pub uses_empty: Option<String>,
    /// The fields and buttons can be used.
    pub can_edit: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// How the last check of a reference went.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Check {
    Running,
    Read,
    /// 1Password has no such field, or it is no reference.
    Refused(String),
    Unreachable(String),
}

/// The page's model, and the checks every credential field shares.
#[derive(Default)]
pub struct SecretsSettings {
    online: bool,
    read_only: bool,
    status: Option<OnePasswordStatus>,
    loading: bool,
    busy: bool,
    error: Option<String>,
    /// Picked and not saved yet: the Connect server has no address.
    picked: Option<OnePasswordMode>,
    checks: BTreeMap<String, Check>,
    /// Saves waiting for their references to be checked.
    held: Vec<(Vec<String>, Intent)>,
}

// By hand so nothing typed beside a reference prints.
impl fmt::Debug for SecretsSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretsSettings")
            .field("status", &self.status)
            .field("checks", &self.checks)
            .field("held", &self.held.len())
            .finish_non_exhaustive()
    }
}

fn mode_id(mode: OnePasswordMode) -> &'static str {
    match mode {
        OnePasswordMode::DesktopApp => "desktop-app",
        OnePasswordMode::ServiceAccount => "service-account",
        OnePasswordMode::Connect => "connect",
    }
}

fn mode_label(mode: OnePasswordMode) -> &'static str {
    match mode {
        OnePasswordMode::DesktopApp => "Desktop app",
        OnePasswordMode::ServiceAccount => "Service account",
        OnePasswordMode::Connect => "Connect server",
    }
}

/// The references a save would store, when `intent` is one that saves a credential. `typed_key` is
/// the key in the section's own draft, for the two that keep it there.
fn references_in(intent: &Intent, typed_key: &str) -> Vec<String> {
    let mut texts: Vec<&str> = Vec::new();
    match intent {
        Intent::SourceControl {
            input: SourceControlInput::CredentialSubmitted { credential },
        } => texts.push(&credential.token),
        Intent::IssueSettings {
            input: IssueSettingsInput::CredentialSubmitted { credential, .. },
        } => texts.push(&credential.secret),
        Intent::AnswerSecret {
            answer: ot_client::SecretAnswer::Save { value },
            ..
        } => texts.push(value),
        Intent::TextGen {
            input: crate::textgen_settings::TextGenInput::SaveKey,
        }
        | Intent::LocalModels {
            input: crate::local_models_settings::LocalModelsInput::SaveKey,
        } => texts.push(typed_key),
        Intent::UsageSources {
            input: crate::usage_sources::UsageSourcesInput::Save { token },
        } => texts.push(token),
        Intent::Mcp { input } => match input {
            McpInput::SaveSecret { secret, .. } => texts.push(&secret.value),
            McpInput::SaveOAuthClient { client, .. } => texts.push(&client.client_secret),
            McpInput::Connect { form } => {
                texts.extend(form.secrets.iter().map(|secret| secret.value.as_str()));
                texts.extend(form.entries.iter().map(|entry| entry.value.as_str()));
            }
            _ => {}
        },
        _ => {}
    }
    let mut references: Vec<String> = texts
        .into_iter()
        .filter(|text| is_reference(text))
        .map(|text| text.trim().to_owned())
        .collect();
    references.sort();
    references.dedup();
    references
}

impl SecretsSettings {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.busy = false;
            self.held.clear();
            self.checks.retain(|_, check| *check != Check::Running);
        }
    }

    pub(crate) fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// Whether a reference can be checked from here.
    pub(crate) fn can_check(&self) -> bool {
        self.online && !self.read_only
    }

    /// Another page was opened: what was found out before may no longer be so.
    pub(crate) fn forget_checks(&mut self) {
        self.checks.retain(|_, check| *check == Check::Running);
    }

    /// Let `intent` through, or keep it until the references it would save have been checked.
    ///
    /// # Errors
    /// The effects that check them; the intent comes back from [`Self::release`]. None when a
    /// reference is refused, which its field says.
    pub(crate) fn hold(&mut self, intent: Intent, typed_key: &str) -> Result<Intent, Vec<Effect>> {
        let references = references_in(&intent, typed_key);
        // A device `otd` takes no credential from is told so by the call itself.
        if references.is_empty() || self.read_only || !self.online {
            return Ok(intent);
        }
        let mut wait = false;
        let mut effects = Vec::new();
        for reference in &references {
            if check_reference(reference).is_err() {
                return Err(Vec::new());
            }
            match self.checks.get(reference) {
                Some(Check::Refused(_)) => return Err(Vec::new()),
                Some(Check::Read | Check::Unreachable(_)) => {}
                Some(Check::Running) => wait = true,
                None => {
                    wait = true;
                    effects.extend(self.check(reference));
                }
            }
        }
        if !wait {
            return Ok(intent);
        }
        if !self.held.iter().any(|(_, held)| *held == intent) {
            self.held.push((references, intent));
        }
        Err(effects)
    }

    /// The saves whose references have all been read. One with a reference that was not is dropped:
    /// its field says why, and the user decides.
    pub(crate) fn release(&mut self) -> Vec<(Vec<String>, Intent)> {
        let mut ready = Vec::new();
        for (references, intent) in std::mem::take(&mut self.held) {
            let checks: Vec<_> = references.iter().map(|r| self.checks.get(r)).collect();
            if checks.contains(&Some(&Check::Running)) {
                self.held.push((references, intent));
            } else if checks.iter().all(|check| *check == Some(&Check::Read)) {
                ready.push((references, intent));
            }
        }
        ready
    }

    /// Whether `intent` would still save exactly `references`: a key kept in a section's draft may
    /// have been changed while it was held.
    pub(crate) fn still_saves(references: &[String], intent: &Intent, typed_key: &str) -> bool {
        references_in(intent, typed_key) == references
    }

    fn check(&mut self, reference: &str) -> Option<Effect> {
        if self.checks.get(reference) == Some(&Check::Running) {
            return None;
        }
        self.checks.insert(reference.to_owned(), Check::Running);
        Some(Effect::CheckSecretReference {
            reference: reference.to_owned(),
        })
    }

    /// The way to sign in on show: the one picked, else the one saved.
    fn shown_mode(&self) -> OnePasswordMode {
        self.picked
            .or(self.status.as_ref().map(|status| status.config.mode))
            .unwrap_or_default()
    }

    fn can_edit(&self) -> bool {
        self.online && !self.read_only && self.status.is_some() && !self.busy
    }

    fn save(&mut self, update: OnePasswordUpdate) -> Vec<Effect> {
        self.busy = true;
        self.error = None;
        vec![Effect::SaveSecretsSettings { update }]
    }

    fn save_config(&mut self, change: impl FnOnce(&mut OnePasswordConfig)) -> Vec<Effect> {
        let Some(status) = self.status.as_ref().filter(|_| self.can_edit()) else {
            return Vec::new();
        };
        let saved = status.config.clone();
        let mut config = saved.clone();
        config.mode = self.shown_mode();
        change(&mut config);
        if config == saved {
            return Vec::new();
        }
        self.save(OnePasswordUpdate {
            config: Some(config),
            token: None,
        })
    }

    fn save_token(&mut self, token: Option<String>) -> Vec<Effect> {
        let mode = self.shown_mode();
        if !self.can_edit() || mode == OnePasswordMode::DesktopApp {
            return Vec::new();
        }
        self.save(OnePasswordUpdate {
            config: None,
            token: Some(OnePasswordToken { mode, token }),
        })
    }

    fn load(&mut self) -> Vec<Effect> {
        if !self.online || self.read_only || self.loading {
            return Vec::new();
        }
        self.loading = true;
        vec![Effect::LoadSecretsStatus]
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(input) => self.input(input),
            Event::Loaded(status) => {
                self.loading = false;
                self.status = Some(status);
                Vec::new()
            }
            Event::LoadFailed(failure) => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::Saved(status) => {
                self.busy = false;
                self.error = None;
                if self.picked == Some(status.config.mode) {
                    self.picked = None;
                }
                self.status = Some(status);
                // What was found out with the old settings says nothing of the new ones.
                self.forget_checks();
                Vec::new()
            }
            Event::SaveFailed(failure) => {
                self.busy = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::Checked { reference, result } => {
                let check = match result {
                    Ok(SecretCheck { ok: true, .. }) => Check::Read,
                    Ok(SecretCheck { error, problem, .. }) => {
                        let why = error
                            .unwrap_or_else(|| "1Password could not read the reference".to_owned());
                        match problem {
                            Some(SecretCheckProblem::Malformed | SecretCheckProblem::NotFound) => {
                                Check::Refused(why)
                            }
                            Some(SecretCheckProblem::Unavailable) | None => Check::Unreachable(why),
                        }
                    }
                    Err(failure) => Check::Unreachable(failure.message),
                };
                self.checks.insert(reference, check);
                // The page shows how the last read went.
                if self.status.is_some() {
                    self.load()
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn input(&mut self, input: SecretsInput) -> Vec<Effect> {
        match input {
            SecretsInput::Open => {
                self.error = None;
                self.picked = None;
                self.load()
            }
            SecretsInput::Refresh => {
                if !self.can_edit() {
                    return Vec::new();
                }
                self.busy = true;
                self.error = None;
                vec![Effect::RefreshSecrets]
            }
            SecretsInput::ModeChosen { id } => {
                let Some(mode) = MODES.into_iter().find(|mode| mode_id(*mode) == id) else {
                    return Vec::new();
                };
                if !self.can_edit() {
                    return Vec::new();
                }
                self.picked = Some(mode);
                self.error = None;
                let no_host = self
                    .status
                    .as_ref()
                    .is_none_or(|status| status.config.connect_host.is_none());
                if mode == OnePasswordMode::Connect && no_host {
                    // Saved with its address.
                    return Vec::new();
                }
                let effects = self.save_config(|_| {});
                if effects.is_empty() {
                    self.picked = None;
                }
                effects
            }
            SecretsInput::AccountCommitted { text } => {
                let text = text.trim().to_owned();
                self.save_config(|config| config.account = (!text.is_empty()).then_some(text))
            }
            SecretsInput::HostCommitted { text } => {
                let text = text.trim().to_owned();
                self.save_config(|config| config.connect_host = (!text.is_empty()).then_some(text))
            }
            SecretsInput::TokenSubmitted { token } => {
                let token = token.trim().to_owned();
                if token.is_empty() {
                    return Vec::new();
                }
                self.save_token(Some(token))
            }
            SecretsInput::TokenCleared => self.save_token(None),
            SecretsInput::Check { reference } => {
                if !self.online || self.read_only {
                    return Vec::new();
                }
                match check_reference(&reference) {
                    Ok(reference) => self.check(reference).into_iter().collect(),
                    Err(_) => Vec::new(),
                }
            }
        }
    }

    /// How each check went, for [`credential_field`].
    #[must_use]
    pub fn checks(&self) -> Vec<CredentialCheckView> {
        self.checks
            .iter()
            .map(|(reference, check)| {
                let (message, tone) = match check {
                    Check::Running => (
                        "Asking 1Password. It may ask you to approve this.".to_owned(),
                        Tone::Neutral,
                    ),
                    Check::Read => ("1Password can read this.".to_owned(), Tone::Success),
                    Check::Refused(why) => (why.clone(), Tone::Danger),
                    Check::Unreachable(why) => (why.clone(), Tone::Warning),
                };
                CredentialCheckView {
                    reference: reference.clone(),
                    checking: *check == Check::Running,
                    message,
                    tone,
                    refused: matches!(check, Check::Refused(_)),
                    unreachable: matches!(check, Check::Unreachable(_)),
                }
            })
            .collect()
    }

    fn status_rows(&self) -> Vec<SecretsStatusRowView> {
        let row = |id: &str, label: &str, description: String, status: &str, status_tone| {
            SecretsStatusRowView {
                id: id.to_owned(),
                label: label.to_owned(),
                description,
                status_label: status.to_owned(),
                status_tone,
            }
        };
        let Some(status) = &self.status else {
            return Vec::new();
        };
        let mut rows = vec![if status.op_installed {
            row(
                "op",
                "Command-line tool",
                match &status.op_version {
                    Some(version) => format!("op {version}"),
                    None => "op did not tell its version.".to_owned(),
                },
                "Installed",
                Tone::Success,
            )
        } else {
            row(
                "op",
                "Command-line tool",
                "Install op from https://developer.1password.com/docs/cli, then open this page \
                 again. OpenThrottle reads references with it."
                    .to_owned(),
                "Not installed",
                if status.set_up {
                    Tone::Danger
                } else {
                    Tone::Neutral
                },
            )
        }];
        let mode = status.mode.map(mode_label).unwrap_or_default();
        // A missing `op` is the row above, with its fix.
        rows.push(match &status.problem {
            Some(problem) if status.op_installed => row(
                "sign-in",
                "Sign-in",
                problem.clone(),
                "Needs attention",
                Tone::Danger,
            ),
            _ if !status.set_up => row(
                "sign-in",
                "Sign-in",
                "No credential uses 1Password yet.".to_owned(),
                "Not in use",
                Tone::Neutral,
            ),
            _ => row(
                "sign-in",
                "Sign-in",
                match status.token_source {
                    Some(OnePasswordTokenSource::Environment) => {
                        format!("{mode}, with the token in otd's environment.")
                    }
                    Some(OnePasswordTokenSource::Saved) => format!("{mode}, with the saved token."),
                    None => format!("{mode}. 1Password asks you when a value is read."),
                },
                "Set up",
                Tone::Success,
            ),
        });
        if let Some(failure) = &status.last_failure {
            rows.push(row(
                "last-read",
                "Last read",
                failure.message.clone(),
                "Failed",
                Tone::Warning,
            ));
        }
        rows
    }

    fn use_view(
        &self,
        used: &SecretReferenceUse,
        checks: &[CredentialCheckView],
    ) -> SecretsUseView {
        let place = match used.field {
            SecretField::McpServer => "MCP server",
            SecretField::McpOAuthClient => "MCP server, OAuth client secret",
            SecretField::Forge => "Source control",
            SecretField::IssueTracker => "Issue tracker",
            SecretField::TextGeneration => "Background text",
            SecretField::LocalModels => "Models",
            SecretField::Other => "Credential",
        };
        let owner = match used.field {
            SecretField::LocalModels => "Local models API key".to_owned(),
            SecretField::TextGeneration => format!("{} API key", used.owner),
            _ if used.owner.is_empty() => "A server that was removed".to_owned(),
            _ => used.owner.clone(),
        };
        SecretsUseView {
            label: match &used.detail {
                Some(detail) => format!("{owner}, {detail}"),
                None => owner,
            },
            place: match &used.repository {
                Some(repository) => format!("{place}, only in {repository}"),
                None => place.to_owned(),
            },
            reference: used.reference.clone(),
            field: credential_field(&used.reference, checks),
        }
    }

    /// The page.
    #[must_use]
    pub fn view(&self) -> SecretsSettingsView {
        let status = self.status.clone().unwrap_or_default();
        let mode = self.shown_mode();
        let checks = self.checks();
        let can_edit = self.can_edit();
        let (mode_description, token_saved) = match mode {
            OnePasswordMode::DesktopApp => (
                "1Password asks you to approve, as when you use op yourself. In the 1Password app, \
                 turn on Settings › Developer › Integrate with 1Password CLI.",
                false,
            ),
            OnePasswordMode::ServiceAccount => (
                "Nobody is asked, so it suits a computer you are not at. The account can read only \
                 the vaults you gave it.",
                status.service_account_token_saved,
            ),
            OnePasswordMode::Connect => (
                "Reads from your own 1Password Connect server. Nobody is asked.",
                status.connect_token_saved,
            ),
        };
        let needs_host = mode == OnePasswordMode::Connect && status.config.connect_host.is_none();
        SecretsSettingsView {
            explanation: "Any credential in Settings can be a 1Password reference, such as \
                          op://Work/GitHub/token, in place of the key itself. OpenThrottle reads \
                          the value when it is used and keeps it in memory for up to 5 minutes, \
                          never on disk."
                .to_owned(),
            status_heading: "Status".to_owned(),
            status: self.status_rows(),
            refresh_label: if self.busy { "Working…" } else { "Refresh" }.to_owned(),
            refresh_description:
                "Forget the values read so far, so a changed secret is read again \
                                  at once."
                    .to_owned(),
            can_refresh: can_edit,
            sign_in_heading: "1Password sign-in".to_owned(),
            modes: MODES
                .into_iter()
                .map(|choice| SecretsModeView {
                    id: mode_id(choice).to_owned(),
                    label: mode_label(choice).to_owned(),
                    selected: choice == mode,
                })
                .collect(),
            mode_description: if needs_host {
                format!("{mode_description} Enter its address to switch to it.")
            } else {
                mode_description.to_owned()
            },
            environment_note: status.from_environment.then(|| {
                "otd's environment sets how it signs in, so what you choose here has no effect \
                 until those variables are removed and otd restarts."
                    .to_owned()
            }),
            account: (mode == OnePasswordMode::DesktopApp).then(|| SecretsTextView {
                label: "Account".to_owned(),
                description: "Only if you use more than one: its shorthand, sign-in address or ID."
                    .to_owned(),
                value: status.config.account.clone().unwrap_or_default(),
                placeholder: "my.1password.com".to_owned(),
            }),
            host: (mode == OnePasswordMode::Connect).then(|| SecretsTextView {
                label: "Server address".to_owned(),
                description: "https://, or http:// for this computer or a private IP address."
                    .to_owned(),
                value: status.config.connect_host.clone().unwrap_or_default(),
                placeholder: "https://connect.example.com".to_owned(),
            }),
            token: (mode != OnePasswordMode::DesktopApp).then(|| SecretsTokenView {
                label: "Token".to_owned(),
                description: if token_saved {
                    "A token is saved in the Keychain. It is never shown again."
                } else {
                    "No token saved. It is kept in the Keychain; on a computer without one, set it \
                     in otd's environment."
                }
                .to_owned(),
                placeholder: if token_saved {
                    "Paste a new token"
                } else {
                    "Paste the token"
                }
                .to_owned(),
                save_label: "Save token".to_owned(),
                clear_label: "Delete token".to_owned(),
                can_clear: can_edit && token_saved,
            }),
            uses_heading: "Credentials that use a reference".to_owned(),
            uses: status
                .uses
                .iter()
                .map(|used| self.use_view(used, &checks))
                .collect(),
            uses_empty: (self.status.is_some() && status.uses.is_empty()).then(|| {
                "None yet. Type or paste an op:// reference in any credential field.".to_owned()
            }),
            can_edit,
            disabled_reason: if self.read_only {
                Some(READ_ONLY_REASON.to_owned())
            } else if !self.online {
                Some(OFFLINE_REASON.to_owned())
            } else {
                None
            },
            error: self.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests;
