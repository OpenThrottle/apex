//! Settings › Terminal (plan 01a2445b): the shell terminals run and its arguments, which otd
//! stores as the global settings `terminal.shell` and `terminal.shellArgs`, and the terminal's font,
//! size and theme, which each device keeps in its [`AppearancePrefs`].
//!
//! The shell rows are a sub-model of the settings screen, like [`crate::textgen_settings`]: each is
//! edited as a draft and saved with "Save"; "Use login shell" and "Use default" clear the setting.
//! The daemon checks a shell path and refuses one that is not an absolute path to an executable
//! file (`INVALID`); its message is shown under the row. A change applies to terminals opened or
//! restarted after it.
//!
//! Pages that commands open (`terminal.openPagesIn`, plan 01a2bf4e) is a daemon setting too, but a
//! choice saved as it is picked, and otd reads it for each page, so open terminals follow it.
//!
//! The appearance rows are built from the device's prefs with [`AppearancePrefs::terminal_page`]
//! and edited with its `with_terminal_*` functions, as the Appearance page is.

use ot_client::SettingEntry;
use ot_client::domain::{
    CommandPageTarget, DEFAULT_SHELL_ARGS, SettingKey, command_page_target, shell_args,
};
use serde_json::Value;

use crate::appearance::{AppearancePrefs, FontChoiceView, FontRowView};
use crate::browser_settings::BrowserChoiceView;
use crate::client::{ClientFailure, FailureKind};
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::terminal_appearance::{
    TERMINAL_FONT_SIZE_MAX, TERMINAL_FONT_SIZE_MIN, TerminalFont, TerminalThemeSwatchView,
    default_terminal_font_size,
};
use crate::theme_catalogue::ThemeCatalogue;

/// Under the section's title.
const EXPLANATION: &str =
    "The shell the integrated terminal runs. Changes apply to terminals opened or restarted after.";

/// Under Pages that commands open.
const PAGES_HELP: &str = "Where a page opens when a command such as gh auth login opens one, in a \
     terminal or project action started from a thread. Applies at once, to open terminals too. On \
     a Mac, a command that runs open itself is not covered: its page goes to the default browser.";

/// What the user did in the shell rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalSettingsInput {
    /// Read both settings again.
    Refresh,
    /// The shell field changed.
    SetShell { text: String },
    /// Save the typed shell path.
    SaveShell,
    /// Clear `terminal.shell`: terminals run the login shell.
    UseLoginShell,
    /// The arguments field changed (separated by spaces).
    SetArgs { text: String },
    /// Save the typed arguments.
    SaveArgs,
    /// Clear `terminal.shellArgs`: `-l -i`.
    UseDefaultArgs,
    /// A choice of Pages that commands open, by its id.
    SetPagesTarget { id: String },
}

/// What can happen to the shell rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The Terminal page was opened.
    Opened,
    Input(TerminalSettingsInput),
    Loaded {
        shell: SettingEntry,
        args: SettingEntry,
        /// The daemon's login shell, which runs while `terminal.shell` is unset.
        login_shell: Option<String>,
        /// `terminal.openPagesIn`; `None` from a daemon that does not know it.
        pages: Option<SettingEntry>,
    },
    LoadFailed(ClientFailure),
    /// A write came back with the key's new entry.
    Written(SettingEntry),
    WriteFailed {
        key: SettingKey,
        failure: ClientFailure,
    },
}

/// The shell rows' state.
#[derive(Clone, Debug, Default)]
pub struct TerminalSettings {
    online: bool,
    read_only: Option<String>,
    /// The saved shell; `None` until loaded, `Some(None)` for the login shell.
    shell: Option<Option<String>>,
    /// The saved arguments; `None` until loaded, `Some(None)` for the default.
    args: Option<Option<Vec<String>>>,
    /// The daemon's login shell, when it reported one.
    login_shell: Option<String>,
    shell_draft: String,
    args_draft: String,
    loading: bool,
    load_error: Option<String>,
    /// The key being written.
    writing: Option<SettingKey>,
    shell_error: Option<String>,
    args_error: Option<String>,
    /// Where pages that commands open go; `None` until loaded, and on an older daemon.
    pages: Option<CommandPageTarget>,
    pages_error: Option<String>,
}

/// One editable row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalShellRowView {
    pub label: String,
    pub help: String,
    /// What is in effect, in words: "Login shell (zsh)", "/bin/sh", "-l -i (default)".
    pub current: String,
    /// The text field.
    pub draft: String,
    pub placeholder: String,
    /// "Save" works: the draft differs from what is saved and nothing is being written.
    pub can_save: bool,
    /// "Use login shell" or "Use default" works: the setting is set.
    pub can_reset: bool,
    pub reset_label: String,
    /// The daemon's reason for refusing the last save.
    pub error: Option<String>,
    /// This row is being written.
    pub busy: bool,
}

/// Pages that commands open: a choice, saved as it is picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalPagesRowView {
    pub label: String,
    pub help: String,
    pub options: Vec<BrowserChoiceView>,
    /// The daemon's reason for refusing the last change.
    pub error: Option<String>,
    /// This row is being written.
    pub busy: bool,
}

/// The shell part of Settings › Terminal. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalSettingsView {
    pub title: String,
    pub explanation: String,
    pub shell: TerminalShellRowView,
    pub args: TerminalShellRowView,
    /// `None` until read, and with a daemon too old to have it.
    pub pages: Option<TerminalPagesRowView>,
    /// Both settings have been read once.
    pub loaded: bool,
    pub load_error: Option<String>,
    /// The rows can be edited: online, and allowed to change settings.
    pub can_change: bool,
    pub change_disabled_reason: Option<String>,
}

/// The device's part of Settings › Terminal: font, size and theme. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalAppearancePageView {
    pub title: String,
    /// "Same as code font", "System mono", "Custom", with the custom family field.
    pub font: FontRowView,
    pub size_label: String,
    pub size_help: String,
    /// Points.
    pub font_size: u16,
    pub can_increase_size: bool,
    pub can_decrease_size: bool,
    pub size_is_default: bool,
    pub default_font_size: u16,
    pub theme_label: String,
    pub theme_help: String,
    pub themes: Vec<TerminalThemeSwatchView>,
}

impl TerminalSettings {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.writing = None;
        }
    }

    /// This app may not change settings, for `reason` (a paired phone).
    pub(crate) fn set_read_only(&mut self, reason: Option<String>) {
        self.read_only = reason;
    }

    fn can_change(&self) -> bool {
        self.online && self.read_only.is_none() && self.shell.is_some() && self.args.is_some()
    }

    fn load(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.loading = true;
        vec![Effect::LoadTerminalSettings]
    }

    fn write(&mut self, key: SettingKey, value: Option<Value>) -> Vec<Effect> {
        if !self.can_change() || self.writing.is_some() {
            return Vec::new();
        }
        self.writing = Some(key);
        match key {
            SettingKey::TerminalShell => self.shell_error = None,
            SettingKey::TerminalOpenPagesIn => self.pages_error = None,
            _ => self.args_error = None,
        }
        vec![Effect::WriteTerminalSetting { key, value }]
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened | Event::Input(TerminalSettingsInput::Refresh) => self.load(),
            Event::Input(TerminalSettingsInput::SetShell { text }) => {
                self.shell_draft = text;
                self.shell_error = None;
                Vec::new()
            }
            Event::Input(TerminalSettingsInput::SetArgs { text }) => {
                self.args_draft = text;
                self.args_error = None;
                Vec::new()
            }
            Event::Input(TerminalSettingsInput::SaveShell) => {
                let path = self.shell_draft.trim().to_owned();
                if path.is_empty() {
                    self.write(SettingKey::TerminalShell, None)
                } else {
                    self.write(SettingKey::TerminalShell, Some(Value::String(path)))
                }
            }
            Event::Input(TerminalSettingsInput::UseLoginShell) => {
                self.write(SettingKey::TerminalShell, None)
            }
            Event::Input(TerminalSettingsInput::SaveArgs) => {
                let args = split_args(&self.args_draft);
                if args.is_empty() {
                    self.write(SettingKey::TerminalShellArgs, None)
                } else {
                    let value = Value::Array(args.into_iter().map(Value::String).collect());
                    self.write(SettingKey::TerminalShellArgs, Some(value))
                }
            }
            Event::Input(TerminalSettingsInput::UseDefaultArgs) => {
                self.write(SettingKey::TerminalShellArgs, None)
            }
            Event::Input(TerminalSettingsInput::SetPagesTarget { id }) => {
                match CommandPageTarget::parse(&id) {
                    Some(target) if self.pages.is_some_and(|now| now != target) => self.write(
                        SettingKey::TerminalOpenPagesIn,
                        Some(Value::String(target.as_str().to_owned())),
                    ),
                    _ => Vec::new(),
                }
            }
            Event::Loaded {
                shell,
                args,
                login_shell,
                pages,
            } => {
                self.loading = false;
                self.load_error = None;
                self.login_shell = login_shell;
                self.apply(&shell);
                self.apply(&args);
                self.pages = None;
                if let Some(pages) = pages {
                    self.apply(&pages);
                }
                Vec::new()
            }
            Event::LoadFailed(failure) => {
                self.loading = false;
                if failure.kind != FailureKind::Unreachable {
                    self.load_error = Some(failure.message);
                }
                Vec::new()
            }
            Event::Written(entry) => {
                self.writing = None;
                self.apply(&entry);
                Vec::new()
            }
            Event::WriteFailed { key, failure } => {
                self.writing = None;
                let message = (failure.kind != FailureKind::Unreachable).then_some(failure.message);
                match key {
                    SettingKey::TerminalShell => self.shell_error = message,
                    SettingKey::TerminalOpenPagesIn => self.pages_error = message,
                    _ => self.args_error = message,
                }
                Vec::new()
            }
        }
    }

    /// Take a saved entry as the truth, and reset its draft to it.
    fn apply(&mut self, entry: &SettingEntry) {
        match entry.key {
            SettingKey::TerminalShell => {
                let shell = entry
                    .is_set
                    .then(|| entry.value.as_str().map(str::to_owned))
                    .flatten();
                self.shell_draft = shell.clone().unwrap_or_default();
                self.shell = Some(shell);
                self.shell_error = None;
            }
            SettingKey::TerminalShellArgs => {
                let args =
                    (entry.is_set && entry.value.is_array()).then(|| shell_args(&entry.value));
                self.args_draft = args.as_ref().map(|a| a.join(" ")).unwrap_or_default();
                self.args = Some(args);
                self.args_error = None;
            }
            SettingKey::TerminalOpenPagesIn => {
                self.pages = Some(command_page_target(&entry.value));
                self.pages_error = None;
            }
            _ => {}
        }
    }

    /// The Shell row's words while `terminal.shell` is unset: "Login shell (zsh)", or "Login shell"
    /// when the daemon did not say which.
    fn login_shell_label(&self) -> String {
        let name = self
            .login_shell
            .as_deref()
            .and_then(|path| std::path::Path::new(path).file_name())
            .map(|name| name.to_string_lossy().into_owned());
        match name {
            Some(name) => format!("Login shell ({name})"),
            None => "Login shell".to_owned(),
        }
    }

    fn pages_row(&self, target: CommandPageTarget) -> TerminalPagesRowView {
        let options = CommandPageTarget::ALL
            .into_iter()
            .map(|option| BrowserChoiceView {
                id: option.as_str().to_owned(),
                label: match option {
                    CommandPageTarget::Thread => "The thread's browser",
                    CommandPageTarget::Computer => "The computer's browser",
                }
                .to_owned(),
                selected: option == target,
            })
            .collect();
        TerminalPagesRowView {
            label: "Pages that commands open".to_owned(),
            help: PAGES_HELP.to_owned(),
            options,
            error: self.pages_error.clone(),
            busy: self.writing == Some(SettingKey::TerminalOpenPagesIn),
        }
    }

    #[must_use]
    pub fn view(&self) -> TerminalSettingsView {
        let can_change = self.can_change();
        let change_disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else {
            self.read_only.clone()
        };
        let saved_shell = self.shell.clone().flatten();
        let saved_args = self.args.clone().flatten();
        let shell = saved_shell.as_deref().or(self.login_shell.as_deref());
        let default_args = shell
            .map_or(&DEFAULT_SHELL_ARGS[..], |shell| {
                ot_platform::shell::interactive_args(shell.as_ref())
            })
            .join(" ");
        let shell_busy = self.writing == Some(SettingKey::TerminalShell);
        let args_busy = self.writing == Some(SettingKey::TerminalShellArgs);
        let idle = self.writing.is_none();
        TerminalSettingsView {
            title: "Shell".to_owned(),
            explanation: EXPLANATION.to_owned(),
            shell: TerminalShellRowView {
                label: "Shell".to_owned(),
                help: "An absolute path to an executable, such as /bin/zsh. Leave it empty for your login shell."
                    .to_owned(),
                current: saved_shell
                    .clone()
                    .unwrap_or_else(|| self.login_shell_label()),
                draft: self.shell_draft.clone(),
                placeholder: "Login shell".to_owned(),
                can_save: can_change
                    && idle
                    && self.shell_draft.trim() != saved_shell.as_deref().unwrap_or_default(),
                can_reset: can_change && idle && saved_shell.is_some(),
                reset_label: "Use login shell".to_owned(),
                error: self.shell_error.clone(),
                busy: shell_busy,
            },
            args: TerminalShellRowView {
                label: "Arguments".to_owned(),
                help: "Passed to the shell, separated by spaces. Leave it empty for the default."
                    .to_owned(),
                current: saved_args
                    .as_ref()
                    .map_or_else(|| format!("{default_args} (default)"), |a| a.join(" ")),
                draft: self.args_draft.clone(),
                placeholder: default_args,
                can_save: can_change
                    && idle
                    && split_args(&self.args_draft) != saved_args.clone().unwrap_or_default(),
                can_reset: can_change && idle && saved_args.is_some(),
                reset_label: "Use default".to_owned(),
                error: self.args_error.clone(),
                busy: args_busy,
            },
            pages: self.pages.map(|target| self.pages_row(target)),
            loaded: self.shell.is_some() && self.args.is_some(),
            load_error: self.load_error.clone(),
            can_change,
            change_disabled_reason: if can_change {
                None
            } else {
                change_disabled_reason
            },
        }
    }
}

/// Arguments typed into one field: split on whitespace, no quoting.
fn split_args(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

impl AppearancePrefs {
    /// The device's rows of Settings › Terminal.
    #[must_use]
    pub fn terminal_page(&self, catalogue: &ThemeCatalogue) -> TerminalAppearancePageView {
        let prefs = self.clone().normalised();
        let default_size = default_terminal_font_size();
        let option = |font: TerminalFont, label: &str| FontChoiceView {
            id: font.to_stored(),
            label: label.to_owned(),
            selected: font == prefs.terminal_font,
            custom: false,
            stack: AppearancePrefs {
                terminal_font: font,
                ..prefs.clone()
            }
            .terminal_view(catalogue, false)
            .font_stack,
        };
        let custom_name = match &prefs.terminal_font {
            TerminalFont::Custom { name } => name.clone(),
            _ => String::new(),
        };
        let choices = vec![
            option(TerminalFont::SameAsAppMono, "Same as code font"),
            option(TerminalFont::SystemMono, "System mono"),
            FontChoiceView {
                id: "custom".to_owned(),
                label: "Custom".to_owned(),
                selected: matches!(prefs.terminal_font, TerminalFont::Custom { .. }),
                custom: true,
                stack: String::new(),
            },
        ];
        TerminalAppearancePageView {
            title: "Appearance".to_owned(),
            font: FontRowView {
                label: "Font".to_owned(),
                help: "The terminal's font. On this device only.".to_owned(),
                choices,
                custom_name,
                custom_placeholder: "Installed monospaced family".to_owned(),
                custom_help: "Falls back to the system mono font if it is not installed."
                    .to_owned(),
            },
            size_label: "Size".to_owned(),
            size_help: format!(
                "In points, from {TERMINAL_FONT_SIZE_MIN} to {TERMINAL_FONT_SIZE_MAX}. The text size does not change it."
            ),
            font_size: prefs.terminal_font_size,
            can_increase_size: prefs.terminal_font_size < TERMINAL_FONT_SIZE_MAX,
            can_decrease_size: prefs.terminal_font_size > TERMINAL_FONT_SIZE_MIN,
            size_is_default: prefs.terminal_font_size == default_size,
            default_font_size: default_size,
            theme_label: "Theme".to_owned(),
            theme_help:
                "Follow the app's themes and accent, or pick a theme. Each has a light and a dark version."
                    .to_owned(),
            themes: prefs.terminal_themes(catalogue),
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::SettingsScope;
    use serde_json::json;

    use super::*;
    use crate::terminal_themes::PRESETS;

    fn entry(key: SettingKey, value: Option<Value>) -> SettingEntry {
        SettingEntry {
            scope: SettingsScope::Global,
            key,
            is_set: value.is_some(),
            value: value.unwrap_or(Value::Null),
        }
    }

    fn loaded(shell: Option<Value>, args: Option<Value>) -> TerminalSettings {
        let mut model = TerminalSettings::new();
        model.set_online(true);
        assert_eq!(model.update(Event::Opened), [Effect::LoadTerminalSettings]);
        model.update(Event::Loaded {
            shell: entry(SettingKey::TerminalShell, shell),
            args: entry(SettingKey::TerminalShellArgs, args),
            login_shell: None,
            pages: Some(entry(SettingKey::TerminalOpenPagesIn, None)),
        });
        model
    }

    #[test]
    fn where_pages_open_is_saved_as_it_is_picked() {
        let picked = |model: &TerminalSettings| {
            let row = model.view().pages.expect("the row");
            let ids: Vec<String> = row
                .options
                .into_iter()
                .filter(|option| option.selected)
                .map(|option| option.id)
                .collect();
            (ids, row.error, row.busy)
        };
        let pick = |model: &mut TerminalSettings, id: &str| {
            model.update(Event::Input(TerminalSettingsInput::SetPagesTarget {
                id: id.to_owned(),
            }))
        };
        let mut model = loaded(None, None);
        assert_eq!(picked(&model), (vec!["thread".to_owned()], None, false));
        assert!(pick(&mut model, "thread").is_empty(), "no change");
        assert_eq!(
            pick(&mut model, "computer"),
            [Effect::WriteTerminalSetting {
                key: SettingKey::TerminalOpenPagesIn,
                value: Some(json!("computer")),
            }]
        );
        model.update(Event::WriteFailed {
            key: SettingKey::TerminalOpenPagesIn,
            failure: ClientFailure::new(FailureKind::Invalid, "no"),
        });
        assert_eq!(
            picked(&model),
            (vec!["thread".to_owned()], Some("no".to_owned()), false)
        );
        pick(&mut model, "computer");
        model.update(Event::Written(entry(
            SettingKey::TerminalOpenPagesIn,
            Some(json!("computer")),
        )));
        assert_eq!(picked(&model), (vec!["computer".to_owned()], None, false));

        // A daemon without the setting: no row, and the shell rows as ever.
        model.update(Event::Loaded {
            shell: entry(SettingKey::TerminalShell, None),
            args: entry(SettingKey::TerminalShellArgs, None),
            login_shell: None,
            pages: None,
        });
        let view = model.view();
        assert!(view.pages.is_none() && view.loaded && view.can_change);
    }

    #[test]
    fn the_shell_row_names_the_daemons_login_shell() {
        let mut model = TerminalSettings::new();
        model.set_online(true);
        model.update(Event::Opened);
        model.update(Event::Loaded {
            shell: entry(SettingKey::TerminalShell, None),
            args: entry(SettingKey::TerminalShellArgs, None),
            login_shell: Some("/opt/homebrew/bin/fish".to_owned()),
            pages: None,
        });
        assert_eq!(model.view().shell.current, "Login shell (fish)");

        // A saved shell is shown as it is, not the login shell.
        model.update(Event::Written(entry(
            SettingKey::TerminalShell,
            Some(json!("/bin/sh")),
        )));
        assert_eq!(model.view().shell.current, "/bin/sh");
    }

    #[test]
    fn unset_settings_read_as_the_login_shell_and_dash_l_dash_i() {
        let view = loaded(None, None).view();
        assert!(view.loaded && view.can_change);
        assert_eq!(view.shell.current, "Login shell");
        assert_eq!(view.shell.draft, "");
        assert!(!view.shell.can_save && !view.shell.can_reset);
        assert_eq!(view.args.current, "-l -i (default)");
        assert_eq!(view.args.placeholder, "-l -i");
        assert!(view.explanation.contains("opened or restarted after"));
    }

    #[test]
    fn saving_a_shell_writes_it_and_the_answer_becomes_the_truth() {
        let mut model = loaded(None, None);
        model.update(Event::Input(TerminalSettingsInput::SetShell {
            text: " /bin/sh ".into(),
        }));
        assert!(model.view().shell.can_save);
        assert_eq!(
            model.update(Event::Input(TerminalSettingsInput::SaveShell)),
            [Effect::WriteTerminalSetting {
                key: SettingKey::TerminalShell,
                value: Some(json!("/bin/sh")),
            }]
        );
        let busy = model.view();
        assert!(busy.shell.busy && !busy.shell.can_save && !busy.args.can_save);
        model.update(Event::Written(entry(
            SettingKey::TerminalShell,
            Some(json!("/bin/sh")),
        )));
        let view = model.view();
        assert_eq!(view.shell.current, "/bin/sh");
        assert_eq!(view.shell.draft, "/bin/sh");
        assert!(!view.shell.can_save && view.shell.can_reset);
        assert_eq!(
            model.update(Event::Input(TerminalSettingsInput::UseLoginShell)),
            [Effect::WriteTerminalSetting {
                key: SettingKey::TerminalShell,
                value: None,
            }]
        );
    }

    #[test]
    fn a_refused_shell_shows_the_daemons_reason_inline() {
        let mut model = loaded(None, None);
        model.update(Event::Input(TerminalSettingsInput::SetShell {
            text: "/nope".into(),
        }));
        model.update(Event::Input(TerminalSettingsInput::SaveShell));
        model.update(Event::WriteFailed {
            key: SettingKey::TerminalShell,
            failure: ClientFailure::new(
                FailureKind::Invalid,
                "terminal.shell must name an existing file",
            ),
        });
        let view = model.view();
        assert_eq!(
            view.shell.error.as_deref(),
            Some("terminal.shell must name an existing file")
        );
        assert_eq!(view.shell.draft, "/nope");
        assert_eq!(view.args.error, None);
        model.update(Event::Input(TerminalSettingsInput::SetShell {
            text: "/bin/sh".into(),
        }));
        assert_eq!(model.view().shell.error, None);
    }

    #[test]
    fn arguments_are_split_on_spaces_and_empty_means_the_default() {
        let mut model = loaded(None, Some(json!(["-i"])));
        assert_eq!(model.view().args.current, "-i");
        assert_eq!(model.view().args.draft, "-i");
        model.update(Event::Input(TerminalSettingsInput::SetArgs {
            text: "  --login   -i ".into(),
        }));
        assert_eq!(
            model.update(Event::Input(TerminalSettingsInput::SaveArgs)),
            [Effect::WriteTerminalSetting {
                key: SettingKey::TerminalShellArgs,
                value: Some(json!(["--login", "-i"])),
            }]
        );
        model.update(Event::Written(entry(SettingKey::TerminalShellArgs, None)));
        model.update(Event::Input(TerminalSettingsInput::SetArgs {
            text: " ".into(),
        }));
        assert!(!model.view().args.can_save, "empty is already the default");
    }

    #[test]
    fn offline_or_read_only_changes_nothing() {
        let mut model = loaded(None, None);
        model.set_read_only(Some("A phone cannot change this".into()));
        let view = model.view();
        assert!(!view.can_change);
        assert_eq!(
            view.change_disabled_reason.as_deref(),
            Some("A phone cannot change this")
        );
        assert!(
            model
                .update(Event::Input(TerminalSettingsInput::UseLoginShell))
                .is_empty()
        );
        let mut offline = TerminalSettings::new();
        assert!(offline.update(Event::Opened).is_empty());
        assert_eq!(
            offline.view().change_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
    }

    #[test]
    fn the_appearance_rows_follow_the_prefs() {
        let page = AppearancePrefs::default().terminal_page(ThemeCatalogue::built_in());
        let ids: Vec<&str> = page.font.choices.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["app-mono", "system-mono", "custom"]);
        assert!(page.font.choices[0].selected);
        assert_eq!(page.font_size, 12);
        assert!(page.size_is_default && page.can_increase_size && page.can_decrease_size);
        assert_eq!(page.themes.len(), PRESETS.len() + 1);

        let edited = AppearancePrefs::default()
            .with_terminal_font(TerminalFont::custom("Iosevka"))
            .with_terminal_font_size(i64::from(TERMINAL_FONT_SIZE_MAX))
            .with_terminal_theme(PRESETS[0].id)
            .terminal_page(ThemeCatalogue::built_in());
        assert!(edited.font.choices[2].selected);
        assert_eq!(edited.font.custom_name, "Iosevka");
        assert!(!edited.can_increase_size && !edited.size_is_default);
        assert!(edited.themes[1].selected);
    }
}
