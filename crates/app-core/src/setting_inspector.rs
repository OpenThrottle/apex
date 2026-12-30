//! The inheritance inspector of the scoped Settings pages (OT plan 01a2bf4f): the popover of a
//! row's layers button. It shows the chain a setting resolves through at the page's scope, the
//! layer in effect, and every project and repository with a value of its own, and resets all of
//! those. otd resolves the layers (`settings.inspect`); this names them and puts their values in
//! words.

use ot_client::domain::{
    BranchNaming, ChatAccess, DefaultAgent, DriverCapabilities, ForgeKind, IssueTrackerKind,
    ScopedSetting, SettingInspection, SettingKey, SettingSource, SettingsScope, Submodules,
    ThreadMode, WorktreeSettingField, host_mappings,
};
use serde_json::Value;

use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::composer::access_text;
use crate::effect::Effect;
use crate::settings_scope::scope_key;
use crate::thread_settings::{DEVICE_CHOICE, agent_text};
use crate::worktree_settings::{
    WorktreeField, branch_naming_label, submodules_label, thread_mode_label,
};

/// In front of a worktree field's name in a button's key; a typed key is its own name.
const WORKTREE_PREFIX: &str = "worktrees.";
/// In front of a driver id in the key of an agent's switch.
const AGENT_PREFIX: &str = "agents.enabled.";
const NOT_SET: &str = "Not set";
const APPLY_TO_ALL: &str = "Apply to all";
const READ_ONLY_REASON: &str = "Settings can only be changed from the Mac app";

/// The key a worktree row's layers button opens the inspector with; none for a row that is not
/// scoped (the repositories and browser folders).
#[must_use]
pub fn worktree_setting_key(field: WorktreeField) -> Option<String> {
    if field == WorktreeField::ThreadMode {
        return Some(SettingKey::ChatDefaultThreadMode.as_str().to_owned());
    }
    let field = field.setting()?;
    Some(format!("{WORKTREE_PREFIX}{}", field.as_str()))
}

/// The key an agent's switch opens the inspector with.
pub(crate) fn agent_setting_key(driver: &str) -> String {
    format!("{AGENT_PREFIX}{driver}")
}

/// The inverse of [`parse_setting`].
pub(crate) fn setting_key_of(setting: &ScopedSetting) -> String {
    match setting {
        ScopedSetting::Agent(driver) => agent_setting_key(driver),
        ScopedSetting::Worktree(field) => format!("{WORKTREE_PREFIX}{}", field.as_str()),
        ScopedSetting::Key(key) => key.as_str().to_owned(),
    }
}

pub(crate) fn parse_setting(key: &str) -> Option<ScopedSetting> {
    if let Some(driver) = key.strip_prefix(AGENT_PREFIX) {
        return Some(ScopedSetting::Agent(driver.to_owned()));
    }
    match key.strip_prefix(WORKTREE_PREFIX) {
        Some(field) => WorktreeSettingField::parse(field).map(ScopedSetting::Worktree),
        None => SettingKey::parse(key).ok().map(ScopedSetting::Key),
    }
}

/// What the user can do in the inspector. An override's row sends `Intent::ChooseSettingsScope`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingInspectorInput {
    /// A row's layers button: the setting's key ([`worktree_setting_key`] for a worktree row) and
    /// the row's label.
    Open {
        key: String,
        label: String,
    },
    Close,
    /// "Reset all": asks first.
    ResetAll,
    CancelReset,
    ConfirmReset,
    /// With All environments chosen, "Apply to all" on one value: copy that
    /// [`SettingMachinesView::environment`]'s value to every other machine that answers.
    ApplyToAll {
        environment: String,
    },
}

/// What can happen to the inspector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(SettingInspectorInput),
    Loaded(SettingInspection),
    LoadFailed {
        setting: ScopedSetting,
        scope: SettingsScope,
        failure: ClientFailure,
    },
    /// Every override of the setting was cleared.
    Cleared {
        setting: ScopedSetting,
    },
    ClearFailed {
        setting: ScopedSetting,
        failure: ClientFailure,
    },
}

/// One layer of the chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingLayerView {
    /// "Repository", "Project", "All repositories" or "Built-in default".
    pub label: String,
    /// The repository's or project's name.
    pub name: Option<String>,
    /// The layer's value, "Not set", or that the repository is in no project.
    pub value: String,
    pub is_set: bool,
    pub in_effect: bool,
}

/// A project or repository with a value of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingOverrideView {
    /// What `Intent::ChooseSettingsScope` takes.
    pub key: String,
    /// "Project" or "Repository".
    pub kind: String,
    pub name: String,
    pub value: String,
    /// The page shows this one.
    pub current: bool,
}

/// The machines that have one value, with All environments chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingMachinesView {
    /// One of them: what [`SettingInspectorInput::ApplyToAll`] takes.
    pub environment: String,
    pub value: String,
    /// "MacBook, studio".
    pub names: String,
    pub can_apply: bool,
}

/// "Reset all" asking first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingInspectorConfirmView {
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

/// The open popover, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingInspectorView {
    /// The button it hangs from.
    pub key: String,
    /// The setting's label, the heading.
    pub title: String,
    /// Top to bottom, the narrowest scope first. Empty until read.
    pub layers: Vec<SettingLayerView>,
    /// "In effect", beside the layer that applies.
    pub in_effect_label: String,
    /// Which of a repository's several projects applies, and why.
    pub project_note: Option<String>,
    pub loading: bool,
    /// "Set for 1 project and 2 repositories", or that nothing overrides it.
    pub overrides_heading: String,
    pub overrides: Vec<SettingOverrideView>,
    /// "Reset all"; drawn while there are overrides.
    pub reset_label: String,
    pub can_reset: bool,
    pub reset_disabled_reason: Option<String>,
    pub confirm: Option<SettingInspectorConfirmView>,
    pub error: Option<String>,
    /// With All environments chosen: the machines by value, in place of the layers.
    pub machines: Vec<SettingMachinesView>,
    /// The machines left out of that, each with why.
    pub skipped: Vec<String>,
    /// "Apply to all".
    pub apply_label: String,
}

impl SettingInspectorView {
    /// The popover that compares machines, before any has answered.
    pub(crate) fn of_machines(key: &str, title: &str) -> Self {
        Self {
            key: key.to_owned(),
            title: title.to_owned(),
            layers: Vec::new(),
            in_effect_label: String::new(),
            project_note: None,
            loading: true,
            overrides_heading: String::new(),
            overrides: Vec::new(),
            reset_label: String::new(),
            can_reset: false,
            reset_disabled_reason: None,
            confirm: None,
            error: None,
            machines: Vec::new(),
            skipped: Vec::new(),
            apply_label: APPLY_TO_ALL.to_owned(),
        }
    }
}

#[derive(Debug)]
struct Open {
    key: String,
    label: String,
    setting: ScopedSetting,
    scope: SettingsScope,
    inspection: Option<SettingInspection>,
    confirming: bool,
    resetting: bool,
    error: Option<String>,
}

/// The inspector's model: closed, or open on one setting.
#[derive(Debug, Default)]
pub(crate) struct SettingInspector {
    open: Option<Open>,
}

impl SettingInspector {
    pub(crate) fn close(&mut self) {
        self.open = None;
    }

    /// `scope` is the page's, when it has a scope bar; `can_write` that the app may change settings.
    pub(crate) fn update(
        &mut self,
        event: Event,
        scope: Option<SettingsScope>,
        online: bool,
        can_write: bool,
    ) -> Vec<Effect> {
        match event {
            Event::Input(SettingInspectorInput::Open { key, label }) => {
                let (Some(setting), Some(scope)) = (parse_setting(&key), scope) else {
                    return Vec::new();
                };
                self.open = Some(Open {
                    key,
                    label,
                    setting: setting.clone(),
                    scope,
                    inspection: None,
                    confirming: false,
                    resetting: false,
                    error: (!online).then(|| OFFLINE_REASON.to_owned()),
                });
                if online {
                    vec![Effect::InspectSetting { setting, scope }]
                } else {
                    Vec::new()
                }
            }
            Event::Input(SettingInspectorInput::Close) => {
                self.close();
                Vec::new()
            }
            Event::Input(input) => {
                let Some(open) = &mut self.open else {
                    return Vec::new();
                };
                let any = open
                    .inspection
                    .as_ref()
                    .is_some_and(|i| !i.overrides.is_empty());
                let ready = online && can_write && any && !open.resetting;
                match input {
                    SettingInspectorInput::ResetAll if ready => open.confirming = true,
                    SettingInspectorInput::ConfirmReset if ready && open.confirming => {
                        open.confirming = false;
                        open.resetting = true;
                        open.error = None;
                        return vec![Effect::ClearSettingOverrides {
                            setting: open.setting.clone(),
                        }];
                    }
                    SettingInspectorInput::CancelReset => open.confirming = false,
                    _ => {}
                }
                Vec::new()
            }
            Event::Loaded(inspection) => {
                if let Some(open) = &mut self.open
                    && open.setting == inspection.setting
                    && open.scope == inspection.scope
                {
                    open.inspection = Some(inspection);
                    open.error = None;
                }
                Vec::new()
            }
            Event::LoadFailed {
                setting,
                scope,
                failure,
            } => {
                if let Some(open) = &mut self.open
                    && open.setting == setting
                    && open.scope == scope
                {
                    open.error = failure.display();
                }
                Vec::new()
            }
            Event::Cleared { setting } => match &mut self.open {
                Some(open) if open.setting == setting => {
                    open.resetting = false;
                    vec![Effect::InspectSetting {
                        setting,
                        scope: open.scope,
                    }]
                }
                _ => Vec::new(),
            },
            Event::ClearFailed { setting, failure } => {
                if let Some(open) = &mut self.open
                    && open.setting == setting
                {
                    open.resetting = false;
                    open.error = failure.display();
                }
                Vec::new()
            }
        }
    }

    pub(crate) fn view(
        &self,
        catalog: &Catalog,
        capabilities: &[DriverCapabilities],
        online: bool,
        can_write: bool,
    ) -> Option<SettingInspectorView> {
        let open = self.open.as_ref()?;
        let text = |value: &Value| value_text(&open.setting, value, capabilities);
        let inspection = open.inspection.as_ref();
        let layers = inspection.map_or_else(Vec::new, |inspection| {
            let layers = inspection.layers.iter();
            layers
                .map(|layer| SettingLayerView {
                    label: match layer.source {
                        SettingSource::Repository => "Repository",
                        SettingSource::Project => "Project",
                        SettingSource::Global => "All repositories",
                        SettingSource::ProjectFile => crate::actions::shared::FILE,
                        SettingSource::Default => "Built-in default",
                    }
                    .to_owned(),
                    name: layer.scope.and_then(|scope| name_of(catalog, scope)),
                    value: if layer.is_set {
                        text(&layer.value)
                    } else if layer.source == SettingSource::Project && layer.scope.is_none() {
                        "In no project".to_owned()
                    } else {
                        NOT_SET.to_owned()
                    },
                    is_set: layer.is_set,
                    in_effect: layer.in_effect,
                })
                .collect()
        });
        let mut overrides: Vec<_> = inspection.map_or_else(Vec::new, |inspection| {
            let overrides = inspection.overrides.iter();
            overrides
                .map(|own| {
                    let project = matches!(own.scope, SettingsScope::Project(_));
                    let kind = if project { "Project" } else { "Repository" };
                    SettingOverrideView {
                        key: scope_key(own.scope),
                        kind: kind.to_owned(),
                        name: name_of(catalog, own.scope).unwrap_or_else(|| "Unknown".to_owned()),
                        value: text(&own.value),
                        current: own.scope == open.scope,
                    }
                })
                .collect()
        });
        // Projects first, each kind by name as the scope picker lists them.
        overrides.sort_by_cached_key(|o| (o.kind.clone(), o.name.to_lowercase()));
        let projects = overrides.iter().filter(|o| o.kind == "Project").count();
        let who = who(projects, overrides.len() - projects);
        let any = !overrides.is_empty();
        Some(SettingInspectorView {
            key: open.key.clone(),
            title: open.label.clone(),
            layers,
            in_effect_label: "In effect".to_owned(),
            project_note: inspection.and_then(|i| project_note(catalog, i)),
            loading: inspection.is_none() && open.error.is_none(),
            overrides_heading: if any {
                format!("Set for {who}")
            } else {
                "No project or repository sets its own".to_owned()
            },
            overrides,
            reset_label: "Reset all".to_owned(),
            can_reset: any && online && can_write && !open.resetting,
            reset_disabled_reason: if !can_write {
                Some(READ_ONLY_REASON.to_owned())
            } else if !online {
                Some(OFFLINE_REASON.to_owned())
            } else {
                None
            },
            confirm: (open.confirming && any).then(|| {
                let kept = match &open.setting {
                    ScopedSetting::Key(key) if key.never_global() || key.repository_only() => "",
                    _ => " The value for All repositories stays.",
                };
                SettingInspectorConfirmView {
                    message: format!(
                        "Remove \"{}\" from {who}? Their other settings are not touched.{kept}",
                        open.label
                    ),
                    confirm_label: format!("Reset {who}"),
                    cancel_label: "Cancel".to_owned(),
                }
            }),
            error: open.error.clone(),
            machines: Vec::new(),
            skipped: Vec::new(),
            apply_label: APPLY_TO_ALL.to_owned(),
        })
    }
}

fn name_of(catalog: &Catalog, scope: SettingsScope) -> Option<String> {
    match scope {
        SettingsScope::Global => None,
        SettingsScope::Project(id) => catalog.project(id).map(|p| p.project.name.clone()),
        SettingsScope::Repository(id) => catalog.repository(id).map(|r| r.name.clone()),
    }
}

/// "1 project and 2 repositories".
fn who(projects: usize, repositories: usize) -> String {
    let count = |n: usize, one: &str, many: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    [
        count(projects, "project", "projects"),
        count(repositories, "repository", "repositories"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" and ")
}

/// For a repository in several projects, the one whose values it takes. Nothing to say for a
/// setting no project can have.
fn project_note(catalog: &Catalog, inspection: &SettingInspection) -> Option<String> {
    let has_layer = |l: &ot_client::domain::SettingLayer| l.source == SettingSource::Project;
    if inspection.projects.len() < 2 || !inspection.layers.iter().any(has_layer) {
        return None;
    }
    let names: Vec<String> = inspection
        .projects
        .iter()
        .filter_map(|id| name_of(catalog, SettingsScope::Project(*id)))
        .collect();
    let first = names.first()?;
    Some(format!(
        "This repository is in {} projects ({}). {first} applies because it is first by name.",
        inspection.projects.len(),
        names.join(", ")
    ))
}

/// A stored value in words, as its page shows it.
pub(crate) fn value_text(
    setting: &ScopedSetting,
    value: &Value,
    capabilities: &[DriverCapabilities],
) -> String {
    match value {
        Value::Bool(on) => return if *on { "On" } else { "Off" }.to_owned(),
        Value::Null => return null_text(setting).to_owned(),
        _ => {}
    }
    let text = value.as_str();
    let known = match setting {
        // On or off, above.
        ScopedSetting::Agent(_) => None,
        ScopedSetting::Worktree(field) => match field {
            WorktreeSettingField::InactiveDays => Some(match value.as_u64() {
                Some(1) => "After 1 day".to_owned(),
                Some(days) => format!("After {days} days"),
                None => "Off".to_owned(),
            }),
            WorktreeSettingField::BranchPrefix if text == Some("") => Some("No prefix".to_owned()),
            WorktreeSettingField::SparsePatternsPath if text == Some("") => {
                Some("Full checkout".to_owned())
            }
            WorktreeSettingField::Submodules => text
                .and_then(Submodules::parse)
                .map(|mode| submodules_label(mode).to_owned()),
            WorktreeSettingField::BranchNaming => text
                .and_then(BranchNaming::parse)
                .map(|mode| branch_naming_label(mode).to_owned()),
            _ => None,
        },
        ScopedSetting::Key(key) => match key {
            SettingKey::ForgeKind => text
                .and_then(|t| t.parse::<ForgeKind>().ok())
                .map(|kind| kind.display_name().to_owned()),
            SettingKey::IssuesTracker => text
                .and_then(|t| t.parse::<IssueTrackerKind>().ok())
                .map(|kind| kind.display_name().to_owned()),
            SettingKey::ChatDefaultAccess => text
                .and_then(|t| t.parse::<ChatAccess>().ok())
                .map(|access| access_text(access).0.to_owned()),
            SettingKey::ChatDefaultThreadMode => text
                .and_then(ThreadMode::parse)
                .map(|mode| thread_mode_label(mode).to_owned()),
            SettingKey::ChatDefaultAgent => {
                DefaultAgent::from_value(value).map(|agent| agent_text(capabilities, &agent))
            }
            SettingKey::ForgeHostMappings => {
                let mappings: Vec<_> = host_mappings(value)
                    .into_iter()
                    .map(|(host, kind)| format!("{host}: {}", kind.display_name()))
                    .collect();
                Some(if mappings.is_empty() {
                    "None".to_owned()
                } else {
                    mappings.join(", ")
                })
            }
            _ => None,
        },
    };
    known.unwrap_or_else(|| text.map_or_else(|| value.to_string(), str::to_owned))
}

/// What a value of "nothing" means for a setting.
const fn null_text(setting: &ScopedSetting) -> &'static str {
    match setting {
        ScopedSetting::Worktree(WorktreeSettingField::InactiveDays) => "Off",
        ScopedSetting::Key(SettingKey::IssuesTracker) => "Follow the forge",
        ScopedSetting::Key(SettingKey::ForgeKind) => "Detect from remote",
        ScopedSetting::Key(SettingKey::SourceControlBaseBranch) => "Default branch",
        ScopedSetting::Key(SettingKey::ChatDefaultAccess) => "No default",
        ScopedSetting::Key(SettingKey::ChatDefaultAgent) => DEVICE_CHOICE,
        _ => "None",
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ProjectId, RepositoryId};
    use serde_json::json;

    use super::*;
    use crate::client::FailureKind;

    const DRAFT: ScopedSetting = ScopedSetting::Key(SettingKey::SourceControlDraft);

    fn open(model: &mut SettingInspector, scope: SettingsScope, online: bool) -> Vec<Effect> {
        let key = "sourceControl.draft".to_owned();
        let label = "Drafts".to_owned();
        let input = SettingInspectorInput::Open { key, label };
        model.update(Event::Input(input), Some(scope), online, true)
    }

    fn view(model: &SettingInspector) -> SettingInspectorView {
        model
            .view(&Catalog::default(), &[], true, true)
            .expect("open")
    }

    #[test]
    fn reset_all_asks_with_the_count_then_clears_and_reads_again() {
        let scope = SettingsScope::Global;
        let project = SettingsScope::Project(ProjectId::new_v7());
        let repositories = [(); 2].map(|()| SettingsScope::Repository(RepositoryId::new_v7()));
        let mut stored = vec![(scope, json!(false)), (project, json!(true))];
        stored.extend(repositories.map(|at| (at, json!(false))));
        let mut model = SettingInspector::default();
        let read = Effect::InspectSetting {
            setting: DRAFT,
            scope,
        };
        assert_eq!(open(&mut model, scope, true), std::slice::from_ref(&read));
        assert!(view(&model).loading);
        let send = |model: &mut SettingInspector, event| model.update(event, None, true, true);
        let input = |model: &mut SettingInspector, input| send(model, Event::Input(input));
        assert_eq!(input(&mut model, SettingInspectorInput::ResetAll), []);
        assert!(view(&model).confirm.is_none(), "nothing read yet");

        let loaded = |stored: &[_]| {
            Event::Loaded(SettingInspection::new(
                DRAFT,
                scope,
                vec![],
                json!(true),
                stored,
            ))
        };
        send(&mut model, loaded(&stored));
        let shown = view(&model);
        assert_eq!(
            shown.overrides_heading,
            "Set for 1 project and 2 repositories"
        );
        assert_eq!(shown.overrides[0].kind, "Project");
        // Confirming without having asked does nothing.
        assert_eq!(input(&mut model, SettingInspectorInput::ConfirmReset), []);
        input(&mut model, SettingInspectorInput::ResetAll);
        let confirm = view(&model).confirm.expect("asks");
        assert!(confirm.message.contains("1 project and 2 repositories"));
        input(&mut model, SettingInspectorInput::CancelReset);
        assert!(view(&model).confirm.is_none());
        input(&mut model, SettingInspectorInput::ResetAll);
        assert_eq!(
            input(&mut model, SettingInspectorInput::ConfirmReset),
            [Effect::ClearSettingOverrides { setting: DRAFT }]
        );
        assert!(!view(&model).can_reset, "on its way");
        let failure = ClientFailure::new(FailureKind::Invalid, "refused");
        let failed = Event::ClearFailed {
            setting: DRAFT,
            failure,
        };
        send(&mut model, failed);
        assert!(view(&model).error.is_some() && view(&model).can_reset);
        assert_eq!(send(&mut model, Event::Cleared { setting: DRAFT }), [read]);
        send(&mut model, loaded(&stored[..1]));
        let shown = view(&model);
        assert!(shown.overrides.is_empty() && !shown.can_reset);
        assert_eq!(shown.layers[0].value, "Off", "the global value stays");
    }

    #[test]
    fn it_ignores_late_answers_unknown_keys_and_pages_with_no_scope() {
        let mut model = SettingInspector::default();
        let scope = SettingsScope::Repository(RepositoryId::new_v7());
        open(&mut model, scope, true);
        let other = SettingInspection::new(DRAFT, SettingsScope::Global, vec![], Value::Null, &[]);
        model.update(Event::Loaded(other), Some(scope), true, true);
        assert!(view(&model).loading, "another scope's answer");
        model.close();
        for (key, scope) in [
            ("worktrees.nope", Some(scope)),
            ("sourceControl.draft", None),
        ] {
            let input = SettingInspectorInput::Open {
                key: key.to_owned(),
                label: String::new(),
            };
            assert_eq!(model.update(Event::Input(input), scope, true, true), []);
        }
        // Offline it says so, and a phone reads but does not reset.
        assert_eq!(open(&mut model, scope, false), []);
        assert_eq!(view(&model).error.as_deref(), Some(OFFLINE_REASON));
        let phone = model.view(&Catalog::default(), &[], true, false).unwrap();
        assert!(!phone.can_reset);
        assert_eq!(
            phone.reset_disabled_reason.as_deref(),
            Some(READ_ONLY_REASON)
        );
    }

    #[test]
    fn values_read_as_their_page_shows_them() {
        use WorktreeSettingField as Field;
        let key = |key, value: Value| value_text(&ScopedSetting::Key(key), &value, &[]);
        let field = |field, value: Value| value_text(&ScopedSetting::Worktree(field), &value, &[]);
        for (text, wanted) in [
            (field(Field::DryRun, json!(true)), "On"),
            (field(Field::InactiveDays, json!("off")), "Off"),
            (field(Field::InactiveDays, Value::Null), "Off"),
            (field(Field::InactiveDays, json!(14)), "After 14 days"),
            (field(Field::Submodules, json!("top")), "Top level only"),
            (field(Field::BranchPrefix, json!("")), "No prefix"),
            (field(Field::SparsePatternsPath, json!("")), "Full checkout"),
            (
                field(Field::SparsePatternsPath, json!(".sparse")),
                ".sparse",
            ),
            (field(Field::BranchPrefix, json!("ot/")), "ot/"),
            (
                field(Field::BranchNaming, json!("staticPrefix")),
                "Static prefix",
            ),
            (key(SettingKey::IssuesTracker, json!("linear")), "Linear"),
            (
                key(SettingKey::IssuesTracker, Value::Null),
                "Follow the forge",
            ),
            (
                key(SettingKey::ChatDefaultAccess, json!("supervised")),
                "Supervised",
            ),
            (key(SettingKey::SourceControlRemote, json!("fork")), "fork"),
            (key(SettingKey::ForgeHostMappings, json!({})), "None"),
            (
                key(
                    SettingKey::ForgeHostMappings,
                    json!({"git.acme.com": "gitlab"}),
                ),
                "git.acme.com: GitLab",
            ),
            (
                key(SettingKey::ChatDefaultAgent, Value::Null),
                DEVICE_CHOICE,
            ),
        ] {
            assert_eq!(text, wanted);
        }
    }

    #[test]
    fn every_scoped_row_has_a_key_the_inspector_reads_back() {
        for field in WorktreeSettingField::ALL {
            let key = format!("{WORKTREE_PREFIX}{}", field.as_str());
            assert_eq!(parse_setting(&key), Some(ScopedSetting::Worktree(field)));
        }
        assert_eq!(
            worktree_setting_key(WorktreeField::DryRun).as_deref(),
            Some("worktrees.dryRun")
        );
        assert_eq!(
            worktree_setting_key(WorktreeField::ThreadMode).as_deref(),
            Some("chat.defaultThreadMode")
        );
        assert_eq!(
            worktree_setting_key(WorktreeField::RepositoriesLocation),
            None
        );
    }
}
