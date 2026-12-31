//! Settings › Permissions (plan 01a29438): the permission mode new threads start in, for all
//! repositories or one (`chat.defaultAccess`). A sub-model of the settings screen, with the scope
//! bar the other per-repository pages have. The daemon applies the setting; this only shows and
//! writes it, and like those pages it is read-only on a phone.
//!
//! With a repository shown, the page also lists what is always allowed there
//! (`repository.rules.list`), each with when it was made and Revoke.

use ot_client::domain::{
    ChatAccess, RepositoryId, RepositoryRule, SettingKey, SettingSource, SettingsScope,
};
use ot_client::{SettingEntry, SettingsOverrides};
use serde_json::{Value, json};

use crate::catalog::Catalog;
use crate::client::{ClientFailure, FailureKind};
use crate::common::{Clock, OFFLINE_REASON, when_label};
use crate::composer::access_text;
use crate::effect::Effect;
use crate::settings_scope::{
    Overriding, RESET_TO_DEFAULTS, SCOPE_LABEL, ScopeBar, ScopedPage, inherited_label, is_gone,
    is_known, layer_name, own_label, reset_label,
};
use crate::source_control::{SourceControlRowInfo, SourceControlSourceKind};
use crate::worktree_settings::WorktreeScopeGroupView;

const KEY: SettingKey = SettingKey::ChatDefaultAccess;
/// The option that stores nothing in the shown scope.
const UNSET: &str = "";
/// A stored "no default", which a repository may hold over a global one (`ot settings set`).
const NONE: &str = "none";
const READ_ONLY_REASON: &str = "Permissions can only be changed from the Mac app";

/// What the user can do on the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionSettingsInput {
    /// The page was shown: read the shown scope.
    Open,
    /// "Reset to defaults" in the scope bar: the shown repository inherits again.
    ResetScope,
    /// The scope picker: a repository id, or `None` for All repositories.
    ScopeChanged { repository_id: Option<String> },
    /// The mode picker: a [`PermissionModeOptionView::id`].
    DefaultAccessChosen { id: String },
    /// The row's "Reset".
    Reset,
    /// "Revoke" on a rule of the shown repository: a [`RepositoryRuleView::id`].
    RevokeRule { id: String },
}

/// What can happen to the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(PermissionSettingsInput),
    /// The shown scope's own entry and the one it inherits: its project's when that is set, else
    /// the global one. The same entry twice at All repositories.
    Loaded {
        own: SettingEntry,
        inherited: SettingEntry,
    },
    LoadFailed {
        scope: SettingsScope,
        failure: ClientFailure,
    },
    /// The shown repository's rules.
    RulesLoaded {
        repository_id: RepositoryId,
        rules: Vec<RepositoryRule>,
    },
    /// A write, or a revoke, was done.
    Written {
        scope: SettingsScope,
    },
    WriteFailed {
        scope: SettingsScope,
        failure: ClientFailure,
    },
}

/// One choice of the mode picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionModeOptionView {
    pub id: String,
    pub label: String,
}

/// One rule of the shown repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryRuleView {
    pub id: String,
    /// The rule as the card showed it: "cargo test", "Edit on src/a.rs".
    pub rule: String,
    /// "Added 11:40 AM", "Added Dec 5, 11:40 AM".
    pub added_label: String,
}

/// The page, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionSettingsView {
    pub scope_label: String,
    pub scope_groups: Vec<WorktreeScopeGroupView>,
    pub scope_selected_label: String,
    /// The project on show; at most one of the two ids is set.
    pub scope_project_id: Option<String>,
    pub scope_repository_id: Option<String>,
    pub scope_status: String,
    pub scope_reset_label: String,
    pub scope_can_reset: bool,
    /// What a reset falls back to, "Resetting goes back to project Apex"; empty at All
    /// repositories, which has no reset here.
    pub scope_reset_note: String,
    pub scope_enabled: bool,
    pub read_only: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
    /// "New threads".
    pub heading: String,
    pub default_access: SourceControlRowInfo,
    pub options: Vec<PermissionModeOptionView>,
    /// The selected option's id.
    pub selected: String,
    /// The rules card is drawn: not for a project, since a rule belongs to one repository.
    pub show_rules: bool,
    /// "Always allowed".
    pub rules_heading: String,
    /// Under the heading: what the list is, that it is empty, or to pick a repository.
    pub rules_note: String,
    /// Oldest first; empty for All repositories.
    pub rules: Vec<RepositoryRuleView>,
    /// "Revoke".
    pub revoke_label: String,
    pub can_revoke: bool,
}

/// The page's model.
#[derive(Debug)]
pub struct PermissionSettings {
    scope: SettingsScope,
    online: bool,
    read_only: bool,
    catalog: Catalog,
    /// The shown scope's entry and the global one.
    loaded: Option<(SettingEntry, SettingEntry)>,
    error: Option<String>,
    overriding: Option<Overriding>,
    /// The shown repository's rules, once read.
    rules: Option<(RepositoryId, Vec<RepositoryRule>)>,
    clock: Clock,
    utc_offset_secs: i32,
}

impl Default for PermissionSettings {
    fn default() -> Self {
        Self::new()
    }
}

fn mode_label(value: &Value) -> Option<&'static str> {
    let access = value.as_str()?.parse::<ChatAccess>().ok()?;
    Some(access_text(access).0)
}

impl PermissionSettings {
    #[must_use]
    pub fn new() -> Self {
        Self {
            scope: SettingsScope::Global,
            online: false,
            read_only: false,
            catalog: Catalog::default(),
            loaded: None,
            error: None,
            overriding: None,
            rules: None,
            clock: Clock::system(),
            utc_offset_secs: 0,
        }
    }

    pub(crate) fn set_clock(&mut self, clock: Clock) {
        self.clock = clock;
    }

    pub(crate) fn set_utc_offset(&mut self, seconds: i32) {
        self.utc_offset_secs = seconds;
    }

    pub(crate) fn set_overrides(&mut self, overrides: &SettingsOverrides) {
        self.overriding = Some(ScopedPage::Permissions.overriding(overrides));
    }

    pub(crate) fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    /// A shown repository that no longer exists gives way to All repositories.
    pub(crate) fn set_catalog(&mut self, catalog: &Catalog) -> Vec<Effect> {
        self.catalog = catalog.clone();
        if is_gone(catalog, self.scope) {
            return self.switch_scope(SettingsScope::Global);
        }
        Vec::new()
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(input) => self.input(input),
            Event::Loaded { own, inherited } => {
                if own.scope == self.scope {
                    self.error = None;
                    self.loaded = Some((own, inherited));
                }
                Vec::new()
            }
            Event::LoadFailed { scope, failure } => {
                if scope != self.scope {
                    return Vec::new();
                }
                if failure.kind == FailureKind::NotFound && scope != SettingsScope::Global {
                    return self.switch_scope(SettingsScope::Global);
                }
                self.error = failure.display();
                Vec::new()
            }
            Event::RulesLoaded {
                repository_id,
                rules,
            } => {
                if self.scope == SettingsScope::Repository(repository_id) {
                    self.rules = Some((repository_id, rules));
                }
                Vec::new()
            }
            Event::Written { scope } => {
                if scope == self.scope {
                    self.load()
                } else {
                    Vec::new()
                }
            }
            Event::WriteFailed { scope, failure } => {
                if scope != self.scope {
                    return Vec::new();
                }
                self.error = failure.display();
                self.load()
            }
        }
    }

    fn input(&mut self, input: PermissionSettingsInput) -> Vec<Effect> {
        match input {
            PermissionSettingsInput::Open => self.load(),
            PermissionSettingsInput::ScopeChanged { repository_id } => {
                match repository_id.as_deref().map(str::parse) {
                    None => self.choose_scope(SettingsScope::Global),
                    Some(Ok(id)) => self.choose_scope(SettingsScope::Repository(id)),
                    Some(Err(_)) => Vec::new(),
                }
            }
            PermissionSettingsInput::DefaultAccessChosen { id } => {
                if !self.can_edit() || id == self.selected() {
                    return Vec::new();
                }
                if id == UNSET {
                    self.clear()
                } else if id == NONE {
                    self.write(Some(Value::Null))
                } else if let Ok(access) = id.parse::<ChatAccess>() {
                    self.write(Some(json!(access.as_str())))
                } else {
                    Vec::new()
                }
            }
            PermissionSettingsInput::Reset => self.clear(),
            PermissionSettingsInput::RevokeRule { id } => {
                let found = self.rules().iter().find(|rule| rule.id.to_string() == id);
                match found {
                    Some(rule) if self.online && !self.read_only => {
                        vec![Effect::RevokeRepositoryRule {
                            repository_id: rule.repository_id,
                            rule_id: rule.id,
                        }]
                    }
                    _ => Vec::new(),
                }
            }
            PermissionSettingsInput::ResetScope => {
                if matches!(self.scope, SettingsScope::Global) {
                    return Vec::new();
                }
                self.clear()
            }
        }
    }

    /// The scope on show.
    pub(crate) const fn scope(&self) -> SettingsScope {
        self.scope
    }

    /// The scope picker's choice: a project or repository the catalog has, or all of them.
    pub(crate) fn choose_scope(&mut self, scope: SettingsScope) -> Vec<Effect> {
        if !self.online || scope == self.scope || !is_known(&self.catalog, scope) {
            return Vec::new();
        }
        self.switch_scope(scope)
    }

    /// Show the scope chosen on another page; the open that follows reads it.
    pub(crate) fn show_scope(&mut self, scope: SettingsScope) {
        if self.scope != scope {
            self.scope = scope;
            self.loaded = None;
            self.rules = None;
            self.error = None;
        }
    }

    fn switch_scope(&mut self, scope: SettingsScope) -> Vec<Effect> {
        self.show_scope(scope);
        self.load()
    }

    fn load(&self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        let mut effects = vec![Effect::LoadPermissionSettings { scope: self.scope }];
        if let SettingsScope::Repository(repository_id) = self.scope {
            effects.push(Effect::LoadRepositoryRules { repository_id });
        }
        effects
    }

    /// The shown repository's rules.
    fn rules(&self) -> &[RepositoryRule] {
        match &self.rules {
            Some((id, rules)) if self.scope == SettingsScope::Repository(*id) => rules,
            _ => &[],
        }
    }

    fn current(&self) -> Option<&(SettingEntry, SettingEntry)> {
        self.loaded
            .as_ref()
            .filter(|(own, _)| own.scope == self.scope)
    }

    fn can_edit(&self) -> bool {
        self.online && !self.read_only && self.current().is_some()
    }

    /// The shown scope stores a value of its own.
    fn is_own(&self) -> bool {
        self.current().is_some_and(|(own, _)| own.is_set)
    }

    fn write(&mut self, value: Option<Value>) -> Vec<Effect> {
        self.error = None;
        vec![Effect::WritePermissionSetting {
            scope: self.scope,
            value,
        }]
    }

    fn clear(&mut self) -> Vec<Effect> {
        if self.can_edit() && self.is_own() {
            self.write(None)
        } else {
            Vec::new()
        }
    }

    fn selected(&self) -> String {
        match self.current() {
            Some((own, _)) if own.is_set => match own.value.as_str() {
                Some(mode) => mode.to_owned(),
                None if self.scope != SettingsScope::Global => NONE.to_owned(),
                None => UNSET.to_owned(),
            },
            _ => UNSET.to_owned(),
        }
    }

    #[must_use]
    pub fn view(&self) -> PermissionSettingsView {
        let repository = matches!(self.scope, SettingsScope::Repository(_));
        let scoped = self.scope != SettingsScope::Global;
        let own = self.is_own();
        let bar = ScopeBar::new(&self.catalog, self.scope, own, self.overriding.as_ref());
        let selected = self.selected();
        let inherited = self
            .current()
            .map(|(_, inherited)| inherited)
            .filter(|entry| entry.is_set);
        let layer = match inherited.map(|entry| entry.scope) {
            Some(SettingsScope::Project(_)) => SettingSource::Project,
            Some(_) => SettingSource::Global,
            None => SettingSource::Default,
        };
        let unset_label = if scoped {
            let mode = inherited
                .and_then(|entry| mode_label(&entry.value))
                .unwrap_or("no default");
            // "Inherit from project Apex (Supervised)": the choice that clears the override.
            let from = layer_name(&self.catalog, self.scope, layer);
            format!("Inherit from {from} ({mode})")
        } else {
            "No default: the one last used for the agent".to_owned()
        };
        let mut options = vec![PermissionModeOptionView {
            id: UNSET.to_owned(),
            label: unset_label,
        }];
        if selected == NONE {
            options.push(PermissionModeOptionView {
                id: NONE.to_owned(),
                label: "No default".to_owned(),
            });
        }
        options.extend(
            ChatAccess::ALL
                .into_iter()
                .map(|access| PermissionModeOptionView {
                    id: access.as_str().to_owned(),
                    label: access_text(access).0.to_owned(),
                }),
        );
        let source = if own {
            SourceControlSourceKind::Own
        } else if scoped && inherited.is_some() {
            SourceControlSourceKind::Inherited
        } else {
            SourceControlSourceKind::Default
        };
        let can_change = self.can_edit();
        PermissionSettingsView {
            scope_label: SCOPE_LABEL.to_owned(),
            scope_groups: bar.groups,
            scope_selected_label: bar.selected_label,
            scope_project_id: bar.project_id,
            scope_repository_id: bar.repository_id,
            scope_status: bar.status,
            scope_reset_label: RESET_TO_DEFAULTS.to_owned(),
            scope_reset_note: bar.reset_note,
            scope_can_reset: scoped && own && can_change,
            scope_enabled: self.online,
            read_only: self.read_only,
            disabled_reason: if self.read_only {
                Some(READ_ONLY_REASON.to_owned())
            } else if !self.online {
                Some(OFFLINE_REASON.to_owned())
            } else {
                None
            },
            error: self.error.clone(),
            heading: "New threads".to_owned(),
            default_access: SourceControlRowInfo {
                key: KEY.as_str().to_owned(),
                label: "Default permission mode".to_owned(),
                description: "The mode a new thread starts in. An agent without it starts in the \
                              highest mode it offers below it. Existing threads, delegated \
                              threads, automations and loop runs keep their own."
                    .to_owned(),
                source,
                source_label: if own {
                    own_label(self.scope).to_owned()
                } else {
                    inherited_label(&self.catalog, self.scope, layer)
                },
                can_reset: can_change && own,
                reset_label: reset_label(self.scope).to_owned(),
                enabled: can_change,
                error: None,
            },
            options,
            selected,
            // Rules belong to a repository, so a project's page leaves them out.
            show_rules: !matches!(self.scope, SettingsScope::Project(_)),
            rules_heading: "Always allowed".to_owned(),
            rules_note: if !repository {
                "Choose a repository above to see what is always allowed in it."
            } else if self.rules.is_none() {
                ""
            } else if self.rules().is_empty() {
                "Nothing yet. \"Always allow in this repository\" on a permission request adds \
                 a rule here."
            } else {
                "Threads and automations in this repository run these without asking. Loop runs \
                 do not use them."
            }
            .to_owned(),
            rules: self
                .rules()
                .iter()
                .map(|rule| RepositoryRuleView {
                    id: rule.id.to_string(),
                    rule: rule.subject(),
                    added_label: format!(
                        "Added {}",
                        when_label(self.clock.now_ms(), rule.created_at.0, self.utc_offset_secs)
                    ),
                })
                .collect(),
            revoke_label: "Revoke".to_owned(),
            can_revoke: self.online && !self.read_only,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(scope: SettingsScope, value: Option<&str>) -> SettingEntry {
        SettingEntry {
            scope,
            key: KEY,
            is_set: value.is_some(),
            value: value.map_or(Value::Null, |v| json!(v)),
        }
    }

    fn choose(id: &str) -> Event {
        Event::Input(PermissionSettingsInput::DefaultAccessChosen { id: id.to_owned() })
    }

    #[test]
    fn a_mode_is_written_and_reset_clears_only_what_the_scope_stores() {
        let mut page = PermissionSettings::new();
        page.set_online(true);
        let global = SettingsScope::Global;
        assert_eq!(
            page.update(Event::Input(PermissionSettingsInput::Open)),
            [Effect::LoadPermissionSettings { scope: global }]
        );
        page.update(Event::Loaded {
            own: entry(global, None),
            inherited: entry(global, None),
        });
        assert_eq!(page.view().selected, "");
        assert_eq!(
            page.update(Event::Input(PermissionSettingsInput::Reset)),
            []
        );
        assert_eq!(
            page.update(choose("auto")),
            [Effect::WritePermissionSetting {
                scope: global,
                value: Some(json!("auto")),
            }]
        );
        page.update(Event::Loaded {
            own: entry(global, Some("auto")),
            inherited: entry(global, Some("auto")),
        });
        let view = page.view();
        assert_eq!(view.selected, "auto");
        assert!(view.default_access.can_reset);
        assert_eq!(
            page.update(choose("")),
            [Effect::WritePermissionSetting {
                scope: global,
                value: None,
            }]
        );
        page.set_read_only(true);
        assert_eq!(page.update(choose("supervised")), []);
    }

    #[test]
    fn a_repository_says_when_its_project_sets_the_mode() {
        let mut page = PermissionSettings::new();
        page.set_online(true);
        let scope = SettingsScope::Repository(RepositoryId::new_v7());
        page.scope = scope;
        let project = SettingsScope::Project(ot_client::domain::ProjectId::new_v7());
        page.update(Event::Loaded {
            own: entry(scope, None),
            inherited: entry(project, Some("supervised")),
        });
        let view = page.view();
        assert_eq!(
            view.options[0].label,
            "Inherit from its project (Supervised)"
        );
        assert_eq!(view.default_access.source_label, "From its project");
        assert!(!view.default_access.can_reset);
    }

    #[test]
    fn a_repositorys_rules_are_listed_and_revoked_by_id() {
        let mut page = PermissionSettings::new();
        page.set_online(true);
        let repository_id = RepositoryId::new_v7();
        page.scope = SettingsScope::Repository(repository_id);
        let rule = RepositoryRule {
            id: ot_client::domain::RepositoryRuleId::new_v7(),
            repository_id,
            spec: ot_client::domain::RuleSpec {
                tool: "Bash".to_owned(),
                kind: ot_client::domain::RuleKind::Command,
                value: "cargo test".to_owned(),
            },
            created_at: ot_client::domain::UnixMillis(0),
        };
        page.update(Event::RulesLoaded {
            repository_id,
            rules: vec![rule.clone()],
        });
        assert_eq!(page.view().rules[0].rule, "cargo test");
        let revoke = Event::Input(PermissionSettingsInput::RevokeRule {
            id: rule.id.to_string(),
        });
        assert_eq!(
            page.update(revoke.clone()),
            [Effect::RevokeRepositoryRule {
                repository_id,
                rule_id: rule.id,
            }]
        );
        page.set_read_only(true);
        assert_eq!(page.update(revoke), []);
    }
}
