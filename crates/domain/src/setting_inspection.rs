//! Where one setting's value comes from (OT plan 01a2bf4f): every layer of a scope with what it
//! stores, the one in effect, and every project and repository with a value of its own.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    AgentSwitches, Patch, ProjectConfig, ProjectId, SettingKey, SettingSource, SettingsScope,
    WorktreeOverrides, WorktreeSettings, WorktreeSettingsPatch,
};

/// One worktree setting, by its field's name on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeSettingField {
    Location,
    StartFromRemote,
    Submodules,
    SparsePatternsPath,
    FastClone,
    PrepareWhileTyping,
    BranchNaming,
    BranchPrefix,
    BranchInstructions,
    DeleteWithDeleted,
    DeleteMerged,
    InactiveDays,
    DeleteMergedBranches,
    DryRun,
}

impl WorktreeSettingField {
    pub const ALL: [Self; 14] = [
        Self::Location,
        Self::StartFromRemote,
        Self::Submodules,
        Self::SparsePatternsPath,
        Self::FastClone,
        Self::PrepareWhileTyping,
        Self::BranchNaming,
        Self::BranchPrefix,
        Self::BranchInstructions,
        Self::DeleteWithDeleted,
        Self::DeleteMerged,
        Self::InactiveDays,
        Self::DeleteMergedBranches,
        Self::DryRun,
    ];

    /// The wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Location => "location",
            Self::StartFromRemote => "startFromRemote",
            Self::Submodules => "submodules",
            Self::SparsePatternsPath => "sparsePatternsPath",
            Self::FastClone => "fastClone",
            Self::PrepareWhileTyping => "prepareWhileTyping",
            Self::BranchNaming => "branchNaming",
            Self::BranchPrefix => "branchPrefix",
            Self::BranchInstructions => "branchInstructions",
            Self::DeleteWithDeleted => "deleteWithDeleted",
            Self::DeleteMerged => "deleteMerged",
            Self::InactiveDays => "inactiveDays",
            Self::DeleteMergedBranches => "deleteMergedBranches",
            Self::DryRun => "dryRun",
        }
    }

    /// The inverse of [`as_str`](Self::as_str).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.as_str() == text)
    }

    /// What a scope's row stores for the field, in its wire form.
    #[must_use]
    pub fn stored(self, row: &WorktreeOverrides) -> Option<Value> {
        let value = match self {
            Self::Location => row.location.as_ref().map(serde_json::to_value),
            Self::StartFromRemote => row.start_from_remote.map(serde_json::to_value),
            Self::Submodules => row.submodules.map(serde_json::to_value),
            Self::SparsePatternsPath => row.sparse_patterns_path.as_ref().map(serde_json::to_value),
            Self::FastClone => row.fast_clone.map(serde_json::to_value),
            Self::PrepareWhileTyping => row.prepare_while_typing.map(serde_json::to_value),
            Self::BranchNaming => row.branch_naming.map(serde_json::to_value),
            Self::BranchPrefix => row.branch_prefix.as_ref().map(serde_json::to_value),
            Self::BranchInstructions => row.branch_instructions.as_ref().map(serde_json::to_value),
            Self::DeleteWithDeleted => row.delete_with_deleted.map(serde_json::to_value),
            Self::DeleteMerged => row.delete_merged.map(serde_json::to_value),
            Self::InactiveDays => row.inactive_days.map(serde_json::to_value),
            Self::DeleteMergedBranches => row.delete_merged_branches.map(serde_json::to_value),
            Self::DryRun => row.dry_run.map(serde_json::to_value),
        };
        // Strings, booleans and numbers always serialize.
        value.and_then(Result::ok)
    }

    /// The field's built-in default. No inactive days is `null`: off.
    #[must_use]
    pub fn default_value(self, defaults: &WorktreeSettings) -> Value {
        match self {
            Self::Location => serde_json::to_value(&defaults.location),
            Self::StartFromRemote => serde_json::to_value(defaults.start_from_remote),
            Self::Submodules => serde_json::to_value(defaults.submodules),
            Self::SparsePatternsPath => serde_json::to_value(&defaults.sparse_patterns_path),
            Self::FastClone => serde_json::to_value(defaults.fast_clone),
            Self::PrepareWhileTyping => serde_json::to_value(defaults.prepare_while_typing),
            Self::BranchNaming => serde_json::to_value(defaults.branch_naming),
            Self::BranchPrefix => serde_json::to_value(&defaults.branch_prefix),
            Self::BranchInstructions => serde_json::to_value(&defaults.branch_instructions),
            Self::DeleteWithDeleted => serde_json::to_value(defaults.delete_with_deleted),
            Self::DeleteMerged => serde_json::to_value(defaults.delete_merged),
            Self::InactiveDays => serde_json::to_value(defaults.inactive_days),
            Self::DeleteMergedBranches => serde_json::to_value(defaults.delete_merged_branches),
            Self::DryRun => serde_json::to_value(defaults.dry_run),
        }
        .unwrap_or_default()
    }

    /// The patch that makes the field inherit and keeps the others.
    #[must_use]
    pub fn clearing(self) -> WorktreeSettingsPatch {
        let mut patch = WorktreeSettingsPatch::default();
        match self {
            Self::Location => patch.location = Patch::Clear,
            Self::StartFromRemote => patch.start_from_remote = Patch::Clear,
            Self::Submodules => patch.submodules = Patch::Clear,
            Self::SparsePatternsPath => patch.sparse_patterns_path = Patch::Clear,
            Self::FastClone => patch.fast_clone = Patch::Clear,
            Self::PrepareWhileTyping => patch.prepare_while_typing = Patch::Clear,
            Self::BranchNaming => patch.branch_naming = Patch::Clear,
            Self::BranchPrefix => patch.branch_prefix = Patch::Clear,
            Self::BranchInstructions => patch.branch_instructions = Patch::Clear,
            Self::DeleteWithDeleted => patch.delete_with_deleted = Patch::Clear,
            Self::DeleteMerged => patch.delete_merged = Patch::Clear,
            Self::InactiveDays => patch.inactive_days = Patch::Clear,
            Self::DeleteMergedBranches => patch.delete_merged_branches = Patch::Clear,
            Self::DryRun => patch.dry_run = Patch::Clear,
        }
        patch
    }
}

/// One setting, a typed key, a worktree field or one agent's switch: `{"key": "chat.autoResume"}`,
/// `{"worktree": "branchPrefix"}` or `{"agent": "codex"}`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScopedSetting {
    Key(SettingKey),
    Worktree(WorktreeSettingField),
    /// Whether the agent with this driver id is on: its own entry in `agents.enabled`, which each
    /// layer sets apart from the others.
    Agent(String),
}

impl ScopedSetting {
    /// What a stored `agents.enabled` value says of one agent.
    #[must_use]
    pub fn agent_in(driver: &str, stored: &Value) -> Option<Value> {
        AgentSwitches::from_value(stored)
            .get(driver)
            .map(Value::Bool)
    }

    /// Whether the setting can be set at that layer at all; the default always counts.
    const fn has_layer(&self, source: SettingSource) -> bool {
        match (self, source) {
            (Self::Worktree(_) | Self::Agent(_), _) | (_, SettingSource::Default) => true,
            (Self::Key(key), SettingSource::Global) => {
                !key.repository_only() && !key.never_global()
            }
            (Self::Key(key), SettingSource::Project) => {
                !key.repository_only() && !key.global_only()
            }
            (Self::Key(key), SettingSource::Repository) => !key.global_only(),
            // Added by [`SettingInspection::with_file`], for the few settings it may give.
            (Self::Key(_), SettingSource::ProjectFile) => false,
        }
    }
}

/// One layer of a setting's chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingLayer {
    pub source: SettingSource,
    /// Whose layer it is: `null` for the default, and for the project of a repository in none.
    pub scope: Option<SettingsScope>,
    /// Whether the layer sets the setting. A stored `null` is a value, so `value` cannot say.
    pub is_set: bool,
    /// The layer's value; `null` when it sets none.
    pub value: Value,
    /// Whether this is the value that applies: the first layer that sets one. One layer is.
    pub in_effect: bool,
}

/// A project or repository with a value of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingOverride {
    pub scope: SettingsScope,
    pub value: Value,
}

/// Where a setting's value at `scope` comes from (`settings.inspect`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingInspection {
    pub setting: ScopedSetting,
    pub scope: SettingsScope,
    /// The chain from `scope` down: repository, project, global, the repository's `project.json`
    /// ([`Self::with_file`]), built-in default. A layer the
    /// setting cannot be set at is left out.
    pub layers: Vec<SettingLayer>,
    /// The projects that hold the repository, by name: the first is the one that applies. Empty
    /// outside a repository's view.
    pub projects: Vec<ProjectId>,
    /// Every project, then every repository, that sets it, each by id.
    pub overrides: Vec<SettingOverride>,
}

impl SettingInspection {
    /// `stored` is every scope that sets the setting, the global one included; `projects` those
    /// that hold the scope's repository, the one it follows first.
    #[must_use]
    pub fn new(
        setting: ScopedSetting,
        scope: SettingsScope,
        projects: Vec<ProjectId>,
        default: Value,
        stored: &[(SettingsScope, Value)],
    ) -> Self {
        let global = (SettingSource::Global, Some(SettingsScope::Global));
        let chain = match scope {
            SettingsScope::Global => vec![global],
            SettingsScope::Project(_) => vec![(SettingSource::Project, Some(scope)), global],
            SettingsScope::Repository(_) => {
                let followed = projects.first().copied().map(SettingsScope::Project);
                vec![
                    (SettingSource::Repository, Some(scope)),
                    (SettingSource::Project, followed),
                    global,
                ]
            }
        };
        let mut layers: Vec<SettingLayer> = chain
            .into_iter()
            .filter(|(source, _)| setting.has_layer(*source))
            .map(|(source, scope)| {
                let own = stored.iter().find(|(at, _)| Some(*at) == scope);
                SettingLayer {
                    source,
                    scope,
                    is_set: own.is_some(),
                    value: own.map(|(_, value)| value.clone()).unwrap_or_default(),
                    in_effect: false,
                }
            })
            .collect();
        layers.push(SettingLayer {
            source: SettingSource::Default,
            scope: None,
            is_set: true,
            value: default,
            in_effect: false,
        });
        if let Some(layer) = layers.iter_mut().find(|layer| layer.is_set) {
            layer.in_effect = true;
        }
        let of = |wanted: fn(&SettingsScope) -> bool| {
            let mut found: Vec<_> = stored.iter().filter(|(at, _)| wanted(at)).collect();
            found.sort_by_key(|(at, _)| match at {
                SettingsScope::Global => String::new(),
                SettingsScope::Project(id) => id.to_string(),
                SettingsScope::Repository(id) => id.to_string(),
            });
            found.into_iter().map(|(scope, value)| SettingOverride {
                scope: *scope,
                value: value.clone(),
            })
        };
        let overrides = of(|at| matches!(at, SettingsScope::Project(_)))
            .chain(of(|at| matches!(at, SettingsScope::Repository(_))))
            .collect();
        Self {
            setting,
            scope,
            layers,
            projects,
            overrides,
        }
    }

    /// The same with what the scope's repository gives in its `project.json` (plan 01a2bf50): a
    /// layer before the default, for a setting that file may hold. Any other is unchanged.
    #[must_use]
    pub fn with_file(mut self, file: &ProjectConfig) -> Self {
        let value = match &self.setting {
            ScopedSetting::Key(SettingKey::ChatDefaultThreadMode) => file
                .default_thread_mode
                .map(|mode| Value::String(mode.as_str().to_owned())),
            ScopedSetting::Worktree(WorktreeSettingField::StartFromRemote) => {
                file.worktree.start_from_remote.map(Value::Bool)
            }
            ScopedSetting::Worktree(WorktreeSettingField::Submodules) => file
                .worktree
                .submodules
                .map(|mode| Value::String(mode.as_str().to_owned())),
            _ => return self,
        };
        if !matches!(self.scope, SettingsScope::Repository(_)) {
            return self;
        }
        // For the thread mode a stored `null` is the same as no value.
        if matches!(self.setting, ScopedSetting::Key(_)) {
            for layer in &mut self.layers {
                layer.is_set = layer.source == SettingSource::Default || !layer.value.is_null();
            }
        }
        let layer = SettingLayer {
            source: SettingSource::ProjectFile,
            scope: None,
            is_set: value.is_some(),
            value: value.unwrap_or_default(),
            in_effect: false,
        };
        self.layers
            .insert(self.layers.len().saturating_sub(1), layer);
        let applies = self.layers.iter().position(|layer| layer.is_set);
        for (at, layer) in self.layers.iter_mut().enumerate() {
            layer.in_effect = Some(at) == applies;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{InactiveDays, RepositoryId};

    #[test]
    fn a_worktree_field_is_named_as_its_struct_field_is_and_clears_only_itself() {
        let defaults = WorktreeSettings::default();
        let wire = serde_json::to_value(&defaults).unwrap();
        let full = WorktreeOverrides {
            location: Some("/w".to_owned()),
            start_from_remote: Some(false),
            submodules: Some(crate::Submodules::Top),
            sparse_patterns_path: Some(".sparse".to_owned()),
            fast_clone: Some(true),
            prepare_while_typing: Some(true),
            branch_naming: Some(crate::BranchNaming::StaticPrefix),
            branch_prefix: Some(String::new()),
            branch_instructions: Some("mine".to_owned()),
            delete_with_deleted: Some(true),
            delete_merged: Some(true),
            inactive_days: Some(InactiveDays::Off),
            delete_merged_branches: Some(true),
            dry_run: Some(true),
        };
        let stored = serde_json::to_value(&full).unwrap();
        for field in WorktreeSettingField::ALL {
            let name = field.as_str();
            assert_eq!(serde_json::to_value(field).unwrap(), json!(name));
            assert_eq!(WorktreeSettingField::parse(name), Some(field));
            assert_eq!(wire.get(name), Some(&field.default_value(&defaults)));
            assert_eq!(stored.get(name).cloned(), field.stored(&full));
            let mut row = full.clone();
            row.apply(&field.clearing());
            for other in WorktreeSettingField::ALL {
                assert_eq!(other.stored(&row).is_none(), other == field, "{name}");
            }
        }
    }

    #[test]
    fn the_first_layer_that_sets_a_value_is_in_effect_a_stored_null_included() {
        let (repository, project) = (RepositoryId::new_v7(), ProjectId::new_v7());
        let scope = SettingsScope::Repository(repository);
        let team = SettingsScope::Project(project);
        let key = ScopedSetting::Key(SettingKey::SourceControlBaseBranch);
        let mut stored = vec![
            (SettingsScope::Global, json!("main")),
            (scope, Value::Null),
            (team, json!("develop")),
        ];
        let drawn = |stored: &[_]| {
            SettingInspection::new(key.clone(), scope, vec![project], Value::Null, stored)
                .layers
                .into_iter()
                .map(|l| (l.source, l.is_set, l.value, l.in_effect))
                .collect::<Vec<_>>()
        };
        use SettingSource::{Default, Global, Project, Repository};
        assert_eq!(
            drawn(&stored),
            [
                (Repository, true, Value::Null, true),
                (Project, true, json!("develop"), false),
                (Global, true, json!("main"), false),
                (Default, true, Value::Null, false),
            ]
        );
        stored.remove(1);
        assert_eq!(drawn(&stored)[0], (Repository, false, Value::Null, false));
        assert!(drawn(&stored)[1].3);
        assert!(drawn(&[])[3].3, "the default when nothing is set");
        // Projects first, and never the global value.
        let seen = SettingInspection::new(key, SettingsScope::Global, vec![], Value::Null, &stored);
        assert_eq!(seen.layers.len(), 2);
        assert_eq!(seen.overrides.len(), 1);
        assert_eq!(seen.overrides[0].scope, team);
    }

    #[test]
    fn a_layer_the_setting_cannot_be_set_at_is_left_out() {
        let scope = SettingsScope::Repository(RepositoryId::new_v7());
        let sources = |key| -> Vec<_> {
            SettingInspection::new(ScopedSetting::Key(key), scope, vec![], Value::Null, &[])
                .layers
                .into_iter()
                .map(|layer| layer.source)
                .collect()
        };
        use SettingSource::{Default, Global, Project, Repository};
        assert_eq!(sources(SettingKey::ForgeKind), [Repository, Default]);
        assert_eq!(
            sources(SettingKey::ChatDefaultAgent),
            [Repository, Project, Default]
        );
        assert_eq!(sources(SettingKey::TerminalShell), [Global, Default]);
    }

    #[test]
    fn a_setting_reads_back_from_the_wire() {
        for (setting, wire) in [
            (
                ScopedSetting::Key(SettingKey::ChatAutoResume),
                json!({"key": "chat.autoResume"}),
            ),
            (
                ScopedSetting::Worktree(WorktreeSettingField::BranchPrefix),
                json!({"worktree": "branchPrefix"}),
            ),
            (
                ScopedSetting::Agent("codex".to_owned()),
                json!({"agent": "codex"}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&setting).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<ScopedSetting>(wire).unwrap(),
                setting
            );
        }
    }

    #[test]
    fn the_project_file_is_a_layer_before_the_default_for_what_it_may_give() {
        let id = RepositoryId::new_v7();
        let scope = SettingsScope::Repository(id);
        let file = ProjectConfig {
            default_thread_mode: Some(crate::ThreadMode::Worktree),
            ..ProjectConfig::default()
        };
        let effective = |setting: ScopedSetting, stored: &[(SettingsScope, Value)]| {
            let found = SettingInspection::new(setting, scope, Vec::new(), Value::Null, stored)
                .with_file(&file);
            let applies: Vec<_> = found.layers.iter().filter(|l| l.in_effect).collect();
            assert_eq!(applies.len(), 1);
            (applies[0].source, applies[0].value.clone())
        };
        let mode = || ScopedSetting::Key(SettingKey::ChatDefaultThreadMode);
        assert_eq!(
            effective(mode(), &[]),
            (SettingSource::ProjectFile, json!("worktree"))
        );
        assert_eq!(
            effective(mode(), &[(SettingsScope::Global, json!("checkout"))]),
            (SettingSource::Global, json!("checkout"))
        );
        // As it resolves: a stored `null` is no value.
        assert_eq!(
            effective(mode(), &[(scope, Value::Null)]).0,
            SettingSource::ProjectFile
        );
        let submodules = ScopedSetting::Worktree(WorktreeSettingField::Submodules);
        assert_eq!(effective(submodules, &[]).0, SettingSource::Default);
        let other = ScopedSetting::Key(SettingKey::ChatAutoResume);
        assert_eq!(effective(other, &[]).0, SettingSource::Default);
    }
}
