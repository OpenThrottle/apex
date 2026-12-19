//! Which loop commands a run uses, and whether it may run them (decisions 3 to 8 and 10 of the
//! per-repository loop commands plan).
//!
//! Each of the three lists (`setup`, per-task `validation`, `final`) is resolved on its own, from
//! the first source that has commands for it: the plan's `run_config`, the repository's setting in
//! otd, the repository's committed `.openthrottle/ot-loop.json` read from the run's worktree, then
//! none. A source that sets a list wins it whole; lists never merge, and an empty list is not
//! set. A list from the file may run only when its approval matches the hash of its current text;
//! the plan's and the setting's commands count as approved. The timeout is resolved the same way
//! but separately (the plan cannot set one): setting, file, then the list's default.
//!
//! The file's `verify` block (plan 01a26879) is resolved beside them, from the file alone: the
//! commands a loop run's agent may run to see the UI. An unapproved block refuses the run like an
//! unapproved list; no block means the run has no verify commands and no screenshot folder.
//!
//! [`resolve_loop_commands`] is the one place that decides this. The runner calls it at the start
//! of a run and again before each task's validation and the final check; the service exposes it
//! to the MCP. `{taskStartSha}` is left as written: only the runner knows it.

use std::fmt;
use std::path::Path;
use std::time::Duration;

use ot_git::loop_config::{self, CONFIG_PATH, FileList, LoopFile};
use ot_store::domain::{LoopCommandList, LoopListKind, RepositoryId};
use ot_store::{Store, StoreError};

use crate::config::{
    CommandList, CostCeiling, DEFAULT_COMMAND_TIMEOUT, DEFAULT_FINAL_TIMEOUT, RunConfig, TurnLimit,
};

/// Where a user approves a file's list, as the refusal names it.
pub const FILE_APPROVAL_PLACE: &str = "the repository's page in the app (Loop validation)";

/// Where a list's commands came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListSource {
    /// The plan's `run_config`.
    Plan,
    /// The repository's setting in otd.
    Setting,
    /// The repository's committed `.openthrottle/ot-loop.json`.
    File,
    /// Nothing sets this list.
    None,
}

impl ListSource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Setting => "setting",
            Self::File => "file",
            Self::None => "none",
        }
    }

    fn describe(self) -> &'static str {
        match self {
            Self::Plan => "the plan's run config",
            Self::Setting => "the repository's otd setting",
            Self::File => ".openthrottle/ot-loop.json",
            Self::None => "nothing",
        }
    }
}

impl fmt::Display for ListSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One list, resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedList {
    pub kind: LoopListKind,
    /// In order, `{taskStartSha}` unsubstituted. Empty when `source` is [`ListSource::None`].
    pub commands: Vec<String>,
    pub source: ListSource,
    /// Whether the list may run: always true unless it comes from the file and the user has not
    /// approved exactly this text.
    pub approved: bool,
    /// The hash an approval of a file's list is keyed on (`ot_git::loop_config::list_hash`); only
    /// for a list from the file.
    pub hash: Option<String>,
    /// The limit for each command.
    pub timeout: Duration,
}

impl ResolvedList {
    /// What the runner runs.
    #[must_use]
    pub fn command_list(&self) -> CommandList {
        CommandList {
            commands: self.commands.clone(),
            timeout: self.timeout,
        }
    }

    /// A file's list that still needs the user's approval.
    #[must_use]
    pub fn needs_approval(&self) -> bool {
        !self.approved
    }
}

/// The file's `verify` block, resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedVerify {
    /// In order, at least one; each a prefix the agent may run with further arguments.
    pub commands: Vec<String>,
    /// What the prompt says about them, as written; empty when the file gives none.
    pub about: String,
    /// Whether the user approved exactly these commands and this `about` for the repository.
    pub approved: bool,
    /// What an approval is keyed on (`ot_git::loop_config::verify_hash`).
    pub hash: String,
}

impl ResolvedVerify {
    /// The commands as a driver's allow rules: each with any further arguments (`<command> *`).
    #[must_use]
    pub fn allowed_patterns(&self) -> Vec<String> {
        self.commands
            .iter()
            .map(|command| format!("{command} *"))
            .collect()
    }
}

/// The three lists a run uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedCommands {
    pub setup: ResolvedList,
    pub validation: ResolvedList,
    pub final_validation: ResolvedList,
    /// The file's `validation.skipBeforeFinal`, true only when the validation list itself comes
    /// from the file: a plan's or the setting's list never skips.
    pub skip_validation_before_final: bool,
    /// The file's `verify` block; `None` when it has none.
    pub verify: Option<ResolvedVerify>,
    /// How long one agent turn may run: the file's `turnTimeoutMinutes`, else the default,
    /// lowered by the plan's own.
    pub turn_limit: TurnLimit,
    /// What the run may spend: the file's `maxRunCostUsd`, lowered by the plan's; `None`, no
    /// ceiling.
    pub cost_ceiling: Option<CostCeiling>,
}

impl ResolvedCommands {
    #[must_use]
    pub const fn list(&self, kind: LoopListKind) -> &ResolvedList {
        match kind {
            LoopListKind::Setup => &self.setup,
            LoopListKind::Validation => &self.validation,
            LoopListKind::Final => &self.final_validation,
        }
    }

    /// The three lists in the order a run uses them.
    pub fn lists(&self) -> impl Iterator<Item = &ResolvedList> {
        [&self.setup, &self.validation, &self.final_validation].into_iter()
    }

    /// The file lists the user has not approved.
    #[must_use]
    pub fn unapproved(&self) -> Vec<&ResolvedList> {
        self.lists().filter(|list| list.needs_approval()).collect()
    }

    /// Whether no source sets any list.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lists().all(|list| list.source == ListSource::None)
    }

    /// The `verify` block when the user has not approved it as it reads now.
    #[must_use]
    pub fn unapproved_verify(&self) -> Option<&ResolvedVerify> {
        self.verify.as_ref().filter(|verify| !verify.approved)
    }

    /// The `verify` block a run may use: present and approved.
    #[must_use]
    pub fn approved_verify(&self) -> Option<&ResolvedVerify> {
        self.verify.as_ref().filter(|verify| verify.approved)
    }

    /// Why a run may not start on these lists and verify block, `None` when every one may run.
    #[must_use]
    pub fn refusal(&self) -> Option<String> {
        let unapproved = self.unapproved();
        let names: Vec<&str> = unapproved.iter().map(|list| list.kind.as_str()).collect();
        let mut what = Vec::new();
        match names.len() {
            0 => {}
            1 => what.push(format!("the {} list", join_names(&names))),
            _ => what.push(format!("the {} lists", join_names(&names))),
        }
        if self.unapproved_verify().is_some() {
            what.push("the verify commands".to_owned());
        }
        if what.is_empty() {
            return None;
        }
        let (verb, them) = if what.len() == 1 && names.len() == 1 {
            ("has", "it")
        } else {
            ("have", "them")
        };
        Some(format!(
            "{} in {CONFIG_PATH} {verb} not been approved: review and approve {them} on \
             {FILE_APPROVAL_PLACE}, then start the run again",
            what.join(" and "),
        ))
    }

    /// The first plan-output lines of a run: nothing configured says so; otherwise each list's
    /// source, timeout and commands.
    #[must_use]
    pub fn describe(&self) -> Vec<String> {
        if self.is_empty() {
            return vec![
                "[loop] no setup, validation or final commands are configured for this \
                 repository, so this run is not validated"
                    .to_owned(),
            ];
        }
        let mut lines = Vec::new();
        for list in self.lists() {
            if list.source == ListSource::None {
                lines.push(format!("[loop] {}: no commands", list.kind));
                continue;
            }
            lines.push(format!(
                "[loop] {} commands from {} (up to {} min each):",
                list.kind,
                list.source.describe(),
                list.timeout.as_secs().div_ceil(60),
            ));
            lines.extend(
                list.commands
                    .iter()
                    .map(|command| format!("[loop]   {command}")),
            );
        }
        lines
    }
}

fn join_names(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Why the lists cannot be resolved.
#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    /// The repository's file cannot be read or parsed; the text says why.
    #[error("{0}")]
    File(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

fn file_list(file: &LoopFile, kind: LoopListKind) -> Option<&FileList> {
    match kind {
        LoopListKind::Setup => file.setup.as_ref(),
        LoopListKind::Validation => file.validation.as_ref(),
        LoopListKind::Final => file.final_validation.as_ref(),
    }
}

fn plan_list(config: &RunConfig, kind: LoopListKind) -> &CommandList {
    match kind {
        LoopListKind::Setup => &config.setup,
        LoopListKind::Validation => &config.validation,
        LoopListKind::Final => &config.final_validation,
    }
}

/// Resolve the three lists for a run of a plan with `plan` as its run config, in `repository`,
/// reading `.openthrottle/ot-loop.json` from `worktree` now (with `worktree.json`'s limits).
///
/// # Errors
/// [`ResolveError::File`] when the file is unreadable, too big, outside the checkout or
/// malformed, even if every list is set elsewhere: a broken file is never ignored silently.
pub async fn resolve_loop_commands(
    store: &Store,
    repository: RepositoryId,
    plan: &RunConfig,
    worktree: &Path,
) -> Result<ResolvedCommands, ResolveError> {
    let file = loop_config::read_file(worktree).map_err(ResolveError::File)?;
    resolve_loop_file(store, repository, plan, file).await
}

/// [`resolve_loop_commands`] for a file already read, such as the one at the run's base commit.
///
/// # Errors
/// As [`resolve_loop_commands`], less the file read.
pub(crate) async fn resolve_loop_file(
    store: &Store,
    repository: RepositoryId,
    plan: &RunConfig,
    file: LoopFile,
) -> Result<ResolvedCommands, ResolveError> {
    let setting = store.loop_commands_setting(repository).await?;
    let turn_limit = TurnLimit::resolve(file.turn_timeout_minutes, plan.plan_turn_timeout_minutes);
    let cost_ceiling =
        CostCeiling::resolve(file.max_run_cost_micros, plan.plan_max_run_cost_micros);
    let mut resolved = Vec::with_capacity(3);
    for kind in LoopListKind::ALL {
        let from_plan = plan_list(plan, kind);
        let from_setting = setting.list(kind).filter(|list| !list.commands.is_empty());
        let from_file = file_list(&file, kind).filter(|list| !list.commands.is_empty());
        let timeout_minutes = setting
            .list(kind)
            .and_then(|list: &LoopCommandList| list.timeout_minutes)
            .or_else(|| file_list(&file, kind).and_then(|list| list.timeout_minutes));
        let timeout = timeout_minutes.map_or_else(
            || {
                if kind == LoopListKind::Final {
                    DEFAULT_FINAL_TIMEOUT
                } else {
                    DEFAULT_COMMAND_TIMEOUT
                }
            },
            |minutes| Duration::from_secs(u64::from(minutes) * 60),
        );
        let (commands, source, approved, hash) = if !from_plan.commands.is_empty() {
            (from_plan.commands.clone(), ListSource::Plan, true, None)
        } else if let Some(list) = from_setting {
            (list.commands.clone(), ListSource::Setting, true, None)
        } else if let Some(list) = from_file {
            let hash = loop_config::list_hash(&list.commands);
            let approved = store
                .loop_list_approved_hash(repository, kind)
                .await?
                .as_deref()
                == Some(hash.as_str());
            (
                list.commands.clone(),
                ListSource::File,
                approved,
                Some(hash),
            )
        } else {
            (Vec::new(), ListSource::None, true, None)
        };
        resolved.push(ResolvedList {
            kind,
            commands,
            source,
            approved,
            hash,
            timeout,
        });
    }
    let verify = match file.verify {
        Some(block) => {
            let hash = block.hash();
            let approved = store
                .loop_verify_approved_hash(repository)
                .await?
                .as_deref()
                == Some(hash.as_str());
            Some(ResolvedVerify {
                commands: block.commands,
                about: block.about,
                approved,
                hash,
            })
        }
        None => None,
    };
    let mut lists = resolved.into_iter();
    let (Some(setup), Some(validation), Some(final_validation)) =
        (lists.next(), lists.next(), lists.next())
    else {
        return Err(ResolveError::File("a loop list went missing".to_owned()));
    };
    Ok(ResolvedCommands {
        setup,
        skip_validation_before_final: file.skip_validation_before_final
            && validation.source == ListSource::File,
        validation,
        final_validation,
        verify,
        turn_limit,
        cost_ceiling,
    })
}

/// One block of the file whose commands differ between two versions of it: its key in the file
/// and its text before and after, one entry per line (empty when the block is absent).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ListChange {
    pub(crate) key: &'static str,
    pub(crate) before: Vec<String>,
    pub(crate) after: Vec<String>,
}

impl ListChange {
    /// Whether this is the `finalValidation` block.
    #[must_use]
    pub(crate) fn is_final(&self) -> bool {
        self.key == file_key(LoopListKind::Final)
    }
}

/// The blocks whose approval-keyed text differs from `before` to `after`, in file order: the
/// three lists' commands, then `verify` (its commands and `about`). Timeouts and
/// `skipBeforeFinal` need no approval, so they are not compared.
#[must_use]
pub(crate) fn list_changes(before: &LoopFile, after: &LoopFile) -> Vec<ListChange> {
    let commands = |file: &LoopFile, kind| {
        file_list(file, kind).map_or_else(Vec::new, |list: &FileList| list.commands.clone())
    };
    let verify = |file: &LoopFile| {
        file.verify.as_ref().map_or_else(Vec::new, |block| {
            let mut lines = block.commands.clone();
            if !block.about.is_empty() {
                lines.push(format!("about: {}", block.about));
            }
            lines
        })
    };
    let mut changes: Vec<ListChange> = LoopListKind::ALL
        .into_iter()
        .map(|kind| ListChange {
            key: file_key(kind),
            before: commands(before, kind),
            after: commands(after, kind),
        })
        .collect();
    changes.push(ListChange {
        key: "verify",
        before: verify(before),
        after: verify(after),
    });
    changes.retain(|change| change.before != change.after);
    changes
}

/// A list's key in the file.
const fn file_key(kind: LoopListKind) -> &'static str {
    match kind {
        LoopListKind::Setup => "setup",
        LoopListKind::Validation => "validation",
        LoopListKind::Final => "finalValidation",
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;
    use ot_store::domain::{LoopCommandsSetting, NewRepository};
    use serde_json::{Value, json};

    use super::*;

    struct World {
        _dir: tempfile::TempDir,
        store: Store,
        repository: RepositoryId,
        worktree: std::path::PathBuf,
    }

    async fn world(file: Option<&str>) -> anyhow::Result<World> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("otd.db")).await?;
        let repository = store
            .register_repository(NewRepository {
                name: "app".to_owned(),
                ..NewRepository::default()
            })
            .await?
            .id;
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(worktree.join(".openthrottle"))?;
        if let Some(file) = file {
            std::fs::write(worktree.join(CONFIG_PATH), file)?;
        }
        Ok(World {
            _dir: dir,
            store,
            repository,
            worktree,
        })
    }

    impl World {
        async fn resolve(&self, run_config: Value) -> Result<ResolvedCommands, ResolveError> {
            let plan = RunConfig::from_plan(Some(&run_config))
                .map_err(|err| ResolveError::File(err.to_string()))?;
            resolve_loop_commands(&self.store, self.repository, &plan, &self.worktree).await
        }

        async fn approve(&self, kind: LoopListKind, commands: &[&str]) -> anyhow::Result<()> {
            let commands: Vec<String> = commands.iter().map(|c| (*c).to_owned()).collect();
            self.store
                .approve_loop_list(
                    self.repository,
                    kind,
                    &loop_config::list_hash(&commands),
                    &commands.join("\n"),
                )
                .await?;
            Ok(())
        }
    }

    fn setting(json: Value) -> anyhow::Result<LoopCommandsSetting> {
        Ok(serde_json::from_value(json)?)
    }

    const FILE: &str = r#"{
        "setup": { "commands": ["file setup"] },
        "validation": { "commands": ["file check {taskStartSha}"], "timeoutMinutes": 7 },
        "finalValidation": { "commands": ["file final"] },
        "uiVerification": { "baseUrl": "http://localhost:{uiPort}" }
    }"#;

    #[tokio::test]
    async fn a_repository_with_only_an_approved_file_uses_it() -> anyhow::Result<()> {
        let w = world(Some(FILE)).await?;
        w.approve(LoopListKind::Setup, &["file setup"]).await?;
        w.approve(LoopListKind::Validation, &["file check {taskStartSha}"])
            .await?;
        w.approve(LoopListKind::Final, &["file final"]).await?;
        let got = w.resolve(json!({})).await?;
        assert!(got.refusal().is_none());
        for list in got.lists() {
            assert_eq!((list.source, list.approved), (ListSource::File, true));
        }
        assert_eq!(
            got.validation.commands,
            ["file check {taskStartSha}"],
            "{{taskStartSha}} is left for the runner"
        );
        assert_eq!(got.validation.timeout, Duration::from_secs(7 * 60));
        assert_eq!(got.setup.timeout, DEFAULT_COMMAND_TIMEOUT);
        assert_eq!(got.final_validation.timeout, DEFAULT_FINAL_TIMEOUT);
        Ok(())
    }

    #[tokio::test]
    async fn an_unapproved_or_changed_file_list_is_refused_by_name() -> anyhow::Result<()> {
        let w = world(Some(FILE)).await?;
        w.approve(LoopListKind::Validation, &["file check {taskStartSha}"])
            .await?;
        w.approve(LoopListKind::Setup, &["something else"]).await?;
        let got = w.resolve(json!({})).await?;
        let kinds: Vec<_> = got.unapproved().iter().map(|l| l.kind).collect();
        assert_eq!(kinds, [LoopListKind::Setup, LoopListKind::Final]);
        assert_eq!(
            got.refusal().as_deref(),
            Some(
                "the setup and final lists in .openthrottle/ot-loop.json have not been approved: \
                 review and approve them on the repository's page in the app (Loop validation), \
                 then start the run again"
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn each_list_takes_the_first_source_that_sets_it() -> anyhow::Result<()> {
        let w = world(Some(FILE)).await?;
        w.store
            .set_loop_commands_setting(
                w.repository,
                setting(json!({
                    "validation": { "commands": ["setting check"], "timeoutMinutes": 3 },
                    "final": { "commands": ["setting final"] }
                }))?,
            )
            .await?;
        let got = w
            .resolve(json!({"run": {"finalValidationCommands": ["plan final"]}}))
            .await?;
        let seen: Vec<_> = got
            .lists()
            .map(|l| (l.source, l.commands.clone(), l.approved))
            .collect();
        assert_eq!(
            seen,
            [
                (ListSource::File, vec!["file setup".to_owned()], false),
                (ListSource::Setting, vec!["setting check".to_owned()], true),
                (ListSource::Plan, vec!["plan final".to_owned()], true),
            ],
            "plan beats setting beats file, per list; plan and setting count as approved"
        );
        assert_eq!(got.validation.timeout, Duration::from_secs(3 * 60));
        assert_eq!(
            got.unapproved().len(),
            1,
            "only the file's list still needs approval"
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_empty_plan_list_has_not_set_it() -> anyhow::Result<()> {
        let w = world(Some(FILE)).await?;
        let got = w
            .resolve(json!({"run": {"setupCommands": [], "validationCommands": ["  "]}}))
            .await?;
        assert_eq!(got.setup.source, ListSource::File);
        assert_eq!(got.validation.source, ListSource::File);
        Ok(())
    }

    #[tokio::test]
    async fn a_setting_timeout_alone_keeps_the_files_commands() -> anyhow::Result<()> {
        let w = world(Some(FILE)).await?;
        w.store
            .set_loop_commands_setting(
                w.repository,
                setting(json!({ "setup": { "timeoutMinutes": 2 } }))?,
            )
            .await?;
        let got = w.resolve(json!({})).await?;
        assert_eq!(got.setup.source, ListSource::File);
        assert_eq!(got.setup.timeout, Duration::from_secs(120));
        Ok(())
    }

    #[tokio::test]
    async fn nothing_configured_says_so() -> anyhow::Result<()> {
        let w = world(None).await?;
        let got = w.resolve(json!({})).await?;
        assert!(got.is_empty() && got.refusal().is_none());
        assert!(got.lists().all(|l| l.source == ListSource::None));
        let lines = got.describe();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("not validated"), "{lines:?}");
        Ok(())
    }

    #[tokio::test]
    async fn the_plan_output_lists_each_lists_commands_and_source() -> anyhow::Result<()> {
        let w = world(None).await?;
        let got = w
            .resolve(json!({"run": {"validationCommands": ["make check"]}}))
            .await?;
        let text = got.describe().join("\n");
        assert!(
            text.contains("validation commands from the plan's run config"),
            "{text}"
        );
        assert!(text.contains("make check"), "{text}");
        assert!(text.contains("setup: no commands"), "{text}");
        Ok(())
    }

    const VERIFY: &str = r#"{
        "verify": { "commands": ["make shots"], "about": "See make shots list." }
    }"#;

    impl World {
        async fn approve_verify(&self, commands: &[&str], about: &str) -> anyhow::Result<()> {
            let commands: Vec<String> = commands.iter().map(|c| (*c).to_owned()).collect();
            self.store
                .approve_loop_verify(
                    self.repository,
                    &loop_config::verify_hash(&commands, about),
                    &commands.join("\n"),
                )
                .await?;
            Ok(())
        }
    }

    #[tokio::test]
    async fn no_verify_block_means_no_verify_commands() -> anyhow::Result<()> {
        let w = world(Some(FILE)).await?;
        let got = w.resolve(json!({})).await?;
        assert_eq!(got.verify, None);
        assert!(got.approved_verify().is_none() && got.unapproved_verify().is_none());
        Ok(())
    }

    #[tokio::test]
    async fn an_unapproved_verify_block_refuses_the_run() -> anyhow::Result<()> {
        let w = world(Some(VERIFY)).await?;
        let got = w.resolve(json!({})).await?;
        assert!(got.approved_verify().is_none());
        assert_eq!(
            got.refusal().as_deref(),
            Some(
                "the verify commands in .openthrottle/ot-loop.json have not been approved: \
                 review and approve them on the repository's page in the app (Loop \
                 validation), then start the run again"
            )
        );

        // Approved for another `about`: still refused.
        w.approve_verify(&["make shots"], "Something else.").await?;
        assert!(w.resolve(json!({})).await?.refusal().is_some());

        w.approve_verify(&["make shots"], "See make shots list.")
            .await?;
        let got = w.resolve(json!({})).await?;
        assert!(got.refusal().is_none(), "{:?}", got.refusal());
        let verify = got.approved_verify().context("approved")?;
        assert_eq!(verify.about, "See make shots list.");
        assert_eq!(verify.allowed_patterns(), ["make shots *"]);
        Ok(())
    }

    #[tokio::test]
    async fn an_unapproved_list_and_verify_block_are_named_together() -> anyhow::Result<()> {
        let w = world(Some(
            r#"{ "setup": { "commands": ["file setup"] },
                 "verify": { "commands": ["make shots"] } }"#,
        ))
        .await?;
        let got = w.resolve(json!({})).await?;
        let refusal = got.refusal().unwrap_or_default();
        assert!(
            refusal.starts_with(
                "the setup list and the verify commands in .openthrottle/ot-loop.json have \
                 not been approved: review and approve them"
            ),
            "{refusal}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_malformed_file_is_an_error_even_when_the_plan_sets_every_list() -> anyhow::Result<()>
    {
        let w = world(Some(r#"{ "setup": { "commands": "make" } }"#)).await?;
        let err = w
            .resolve(json!({"run": {
                "setupCommands": ["a"], "validationCommands": ["b"], "finalValidationCommands": ["c"]
            }}))
            .await
            .err()
            .map(|err| err.to_string())
            .unwrap_or_default();
        assert!(err.contains("setup.commands"), "{err}");
        Ok(())
    }

    #[test]
    fn list_changes_names_each_changed_block_with_its_text_before_and_after() -> anyhow::Result<()>
    {
        let before = loop_config::parse(
            r#"{ "validation": { "commands": ["cargo fmt --all --check"] },
                 "finalValidation": { "commands": ["cargo xtask ci"], "timeoutMinutes": 45 },
                 "verify": { "commands": ["cargo xtask verify-app"] } }"#,
        )
        .map_err(anyhow::Error::msg)?;
        let after = loop_config::parse(
            r#"{ "setup": { "commands": ["true"] },
                 "validation": { "commands": ["cargo fmt --all"], "skipBeforeFinal": true },
                 "finalValidation": { "commands": ["cargo xtask ci"], "timeoutMinutes": 90 },
                 "verify": { "commands": ["cargo xtask verify-app"], "about": "Shots." } }"#,
        )
        .map_err(anyhow::Error::msg)?;
        let changes = list_changes(&before, &after);
        let keys: Vec<&str> = changes.iter().map(|change| change.key).collect();
        // A new timeout or skipBeforeFinal needs no approval, so finalValidation is unchanged.
        assert_eq!(keys, ["setup", "validation", "verify"]);
        assert!(changes[0].before.is_empty());
        assert_eq!(changes[1].before, ["cargo fmt --all --check"]);
        assert_eq!(changes[1].after, ["cargo fmt --all"]);
        assert_eq!(
            changes[2].after,
            ["cargo xtask verify-app", "about: Shots."]
        );
        assert!(!changes.iter().any(ListChange::is_final));
        assert!(list_changes(&after, &after).is_empty());

        let final_only = loop_config::parse(
            r#"{ "validation": { "commands": ["cargo fmt --all --check"] },
                 "finalValidation": { "commands": ["true"] },
                 "verify": { "commands": ["cargo xtask verify-app"] } }"#,
        )
        .map_err(anyhow::Error::msg)?;
        let changes = list_changes(&before, &final_only);
        assert_eq!(changes.len(), 1);
        assert!(changes[0].is_final());
        Ok(())
    }
}
