//! What the `scheduling.*` methods share: the save-time checks (plan 9be2c046, D13) and the list
//! item a schedule is shown as.

use std::path::PathBuf;

use jsonrpsee::types::ErrorObjectOwned;
use ot_agents::AllowedCommandForm;
use ot_api::domain::{
    CheckoutKind, DriverCapabilities, PermissionRequest, RuleSpec, Schedule, ScheduleAction,
    ScheduleDraft, UnixMillis, Workspace, describe_in_zone,
};
use ot_api::{
    AllowedCommandGrant, ApiError, FieldError, RpcResult, SCHEDULE_OVERTAKEN_RUNS,
    SCHEDULE_RECENT_RUNS, ScheduleField, ScheduleGrantOffer, ScheduleGrantScope, ScheduleListItem,
};
use ot_git::{Git, base_ref};
use ot_schedule::ScheduleError;
use ot_store::StoreError;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::agent_switches::schedule_repositories;
use crate::rpc::store_error;

/// The remote a new worktree's base comes from, as the chat runner uses it.
const REMOTE: &str = "origin";

fn field(field: ScheduleField, message: impl Into<String>) -> ApiError {
    ApiError::Field(FieldError::new(field, message))
}

/// The field a schedule rule is about.
pub(crate) fn schedule_error(err: ScheduleError) -> ApiError {
    let which = match &err {
        ScheduleError::BadTimezone(_) => ScheduleField::Timezone,
        ScheduleError::BadTime(_)
        | ScheduleError::BadDateTime(_)
        | ScheduleError::NoWeekdays
        | ScheduleError::BadCron(_)
        | ScheduleError::CronNeverFires
        | ScheduleError::OnceInPast
        | ScheduleError::IntervalTooShort { .. }
        | ScheduleError::IntervalTooLong { .. }
        | ScheduleError::OutOfRange => ScheduleField::Spec,
        ScheduleError::EmptyName => ScheduleField::Name,
        ScheduleError::EmptyPrompt => ScheduleField::Prompt,
        ScheduleError::EmptyCommand | ScheduleError::CommandNotOneLine => ScheduleField::Command,
        ScheduleError::BadOverlapLimit { .. }
        | ScheduleError::ParallelNeedsNewWorktree
        | ScheduleError::ParallelNeedsNewChat => ScheduleField::Overlap,
        ScheduleError::BadTimeout { .. } => ScheduleField::Timeout,
        ScheduleError::TooManyAllowedCommands { .. } | ScheduleError::BadAllowedCommand { .. } => {
            ScheduleField::AllowedCommands
        }
        ScheduleError::BadKeepWorktrees { .. } => ScheduleField::KeepWorktrees,
        ScheduleError::BadKeepDays { .. } => ScheduleField::KeepDays,
        ScheduleError::ChatNeedsCheckout | ScheduleError::SteerNeedsChat => {
            ScheduleField::Destination
        }
        ScheduleError::FullAccessNeedsNewWorktree => ScheduleField::Access,
        ScheduleError::UnknownRepository(_)
        | ScheduleError::ArchivedRepository(_)
        | ScheduleError::UnknownCheckout(_)
        | ScheduleError::CheckoutNotInRepository { .. } => ScheduleField::Workspace,
    };
    field(which, err.to_string())
}

pub(crate) fn rejected(err: ScheduleError) -> ErrorObjectOwned {
    schedule_error(err).into()
}

impl Service {
    /// Check a schedule whole, before it is saved or enabled: its own rules, its repository and
    /// checkout, its driver's capabilities and (for a new worktree) that the base branch resolves.
    /// The first wrong field is an [`ApiError::Field`].
    pub(crate) async fn validate_schedule(
        &self,
        draft: &ScheduleDraft,
        now: UnixMillis,
    ) -> RpcResult<()> {
        ot_schedule::validate_draft(draft, now).map_err(rejected)?;
        let repository_id = draft.workspace.repository_id();
        let repository = self
            .store
            .get_repository(repository_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| rejected(ScheduleError::UnknownRepository(repository_id)))?;
        if repository.archived_at.is_some() {
            return Err(rejected(ScheduleError::ArchivedRepository(repository_id)));
        }
        if let Some(checkout_id) = draft.workspace.checkout_id() {
            let checkout = self
                .store
                .get_checkout(checkout_id)
                .await
                .map_err(store_error)?
                .ok_or_else(|| rejected(ScheduleError::UnknownCheckout(checkout_id)))?;
            if checkout.repository_id != repository_id {
                return Err(rejected(ScheduleError::CheckoutNotInRepository {
                    repository_id,
                    checkout_id,
                }));
            }
        }

        // A command has no agent to check.
        if draft.action == ScheduleAction::Prompt {
            self.check_schedule_agent(draft).await?;
        }

        if let Workspace::NewWorktree { base_branch, .. } = &draft.workspace {
            self.check_base_branch(
                repository_id,
                repository.default_branch.as_deref(),
                base_branch.as_deref(),
            )
            .await?;
        }
        Ok(())
    }

    /// The part of [`Service::validate_schedule`] about the agent a prompt goes to: its driver
    /// must exist and take the draft's model, effort, access and allowed commands.
    async fn check_schedule_agent(&self, draft: &ScheduleDraft) -> RpcResult<()> {
        let caps = self.schedule_driver(&draft.driver).await?;
        if let Some(why) = self
            .agent_refusal(&draft.driver, &schedule_repositories(draft))
            .await
            .map_err(store_error)?
        {
            return Err(field(ScheduleField::Driver, why).into());
        }
        if let Some(model) = &draft.model
            && !caps.models.iter().any(|option| &option.id == model)
        {
            return Err(field(
                ScheduleField::Model,
                format!("{} has no model {model:?}", caps.name),
            )
            .into());
        }
        if let Some(effort) = &draft.effort
            && !caps.efforts.contains(effort)
        {
            return Err(field(
                ScheduleField::Effort,
                format!("{} has no effort {effort:?}", caps.name),
            )
            .into());
        }
        if !caps.access_modes.contains(&draft.access) {
            return Err(field(
                ScheduleField::Access,
                format!(
                    "{} does not offer access {:?}",
                    caps.name,
                    draft.access.as_str()
                ),
            )
            .into());
        }

        if !draft.allowed_commands.is_empty() && !caps.allowed_commands {
            return Err(field(
                ScheduleField::AllowedCommands,
                format!("{} cannot allow shell commands per run", caps.name),
            )
            .into());
        }
        // An entry the driver cannot express, even widened, is refused here too (plan 01a2804e,
        // Q10), so a saved list never holds one the run would drop.
        for entry in &draft.allowed_commands {
            if let Err(reason) = self.driver_form(&draft.driver, entry) {
                return Err(
                    field(ScheduleField::AllowedCommands, format!("{entry}: {reason}")).into(),
                );
            }
        }
        Ok(())
    }

    /// Whether the driver named `driver` can take `entry` as an allowed command on every run
    /// (plan 01a2804e): it must allow commands per run at all, and express this entry, exactly or
    /// widened ([`ot_agents::express_allowed_command`]). Refused as a bad allowed command, so the
    /// error lands on the editor's `allowedCommands` field.
    pub(crate) fn check_driver_allows(&self, driver: &str, entry: &str) -> Result<(), StoreError> {
        self.driver_form(driver, entry).map(drop).map_err(|reason| {
            StoreError::from(ScheduleError::BadAllowedCommand {
                command: entry.to_owned(),
                reason,
            })
        })
    }

    /// What `command` grants on the driver named `driver`, for the schedule editor
    /// (`scheduling.allowedCommandForms`, plan 01a2804e).
    pub(crate) fn allowed_command_grant(
        &self,
        driver: &str,
        command: String,
    ) -> AllowedCommandGrant {
        match self.driver_form(driver, &command) {
            Ok(AllowedCommandForm::Widened { effective }) => AllowedCommandGrant {
                command,
                effective: Some(effective),
                refused: None,
            },
            Ok(AllowedCommandForm::Exact | AllowedCommandForm::Unsupported) => {
                AllowedCommandGrant {
                    command,
                    effective: None,
                    refused: None,
                }
            }
            Err(reason) => AllowedCommandGrant {
                command,
                effective: None,
                refused: Some(reason),
            },
        }
    }

    /// What `entry` grants on the driver named `driver`, never `Unsupported`: the reason it
    /// cannot take the entry instead.
    fn driver_form(&self, driver: &str, entry: &str) -> Result<AllowedCommandForm, String> {
        let caps = self
            .drivers
            .capabilities()
            .into_iter()
            .find(|caps| caps.id == driver)
            .ok_or_else(|| format!("the schedule's driver {driver:?} is unknown"))?;
        match self.drivers.express_allowed_command(driver, entry) {
            Some(form) if caps.allowed_commands && form != AllowedCommandForm::Unsupported => {
                Ok(form)
            }
            _ => Err(format!(
                "{} cannot allow this command on every run",
                caps.name
            )),
        }
    }

    /// What "Allow on every run of <schedule>" offers on `request`, a shell command of a turn
    /// `schedule` started (`chat.permission.scheduleOffer`, plan 01a2804e): each of the request's
    /// scopes that forms an entry the schedule's driver can take, narrowest first, or the first
    /// reason none can.
    pub(crate) fn schedule_grant_offer(
        &self,
        schedule: &Schedule,
        request: &PermissionRequest,
    ) -> ScheduleGrantOffer {
        let mut scopes = Vec::new();
        let mut refused = None;
        let rules = RuleSpec::scopes_for_request(
            &request.tool,
            &request.input,
            request.blocked_path.as_deref(),
        );
        for rule in rules {
            let entry = match ot_schedule::entry_for_rule(&rule) {
                None => continue,
                Some(Ok(entry)) => entry,
                Some(Err(err)) => {
                    refused.get_or_insert_with(|| refusal(err));
                    continue;
                }
            };
            match self.driver_form(&schedule.draft.driver, &entry) {
                Ok(form) => scopes.push(ScheduleGrantScope {
                    rule,
                    effective: match form {
                        AllowedCommandForm::Widened { effective } => Some(effective),
                        AllowedCommandForm::Exact | AllowedCommandForm::Unsupported => None,
                    },
                    entry,
                }),
                Err(reason) => {
                    refused.get_or_insert(reason);
                }
            }
        }
        let max = ot_schedule::MAX_ALLOWED_COMMANDS;
        let driver_name = self
            .drivers
            .capabilities()
            .into_iter()
            .find(|caps| caps.id == schedule.draft.driver)
            .map_or_else(|| schedule.draft.driver.clone(), |caps| caps.name);
        ScheduleGrantOffer {
            schedule_id: schedule.id,
            schedule_name: schedule.draft.name.clone(),
            driver_name,
            refused: if scopes.is_empty() {
                Some(refused.unwrap_or_else(|| {
                    "no safe entry can be formed for this command; allow it once".to_owned()
                }))
            } else {
                None
            },
            scopes,
            full: schedule.draft.allowed_commands.len() >= max,
            max: u32::try_from(max).unwrap_or(u32::MAX),
        }
    }

    async fn schedule_driver(&self, driver: &str) -> RpcResult<DriverCapabilities> {
        self.discover_models_briefly(driver).await;
        self.drivers
            .capabilities()
            .into_iter()
            .find(|caps| caps.id == driver)
            .ok_or_else(|| {
                field(ScheduleField::Driver, format!("unknown driver {driver:?}")).into()
            })
    }

    /// The base a new worktree would branch from must resolve in the repository's primary
    /// checkout: the named branch, else `origin/<default>` (or the local default).
    async fn check_base_branch(
        &self,
        repository_id: ot_api::domain::RepositoryId,
        default_branch: Option<&str>,
        named: Option<&str>,
    ) -> RpcResult<()> {
        let checkouts = self
            .store
            .list_checkouts(Some(repository_id))
            .await
            .map_err(store_error)?;
        let primary = checkouts
            .iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
            .ok_or_else(|| {
                field(
                    ScheduleField::Workspace,
                    "the repository has no primary checkout to branch from",
                )
            })?;
        let wanted = named
            .map(str::trim)
            .filter(|branch| !branch.is_empty())
            .or(default_branch);
        base_ref(
            &Git::new("git"),
            &PathBuf::from(&primary.path),
            wanted,
            REMOTE,
            false,
            &CancellationToken::new(),
        )
        .await
        .map_err(|err| {
            let message = match wanted {
                Some(branch) => format!("the base branch {branch:?} does not resolve: {err}"),
                None => format!("the default branch does not resolve: {err}"),
            };
            field(ScheduleField::BaseBranch, message)
        })?;
        Ok(())
    }

    /// A schedule as the list shows it.
    pub(crate) async fn schedule_item(&self, schedule: Schedule) -> RpcResult<ScheduleListItem> {
        let last_run = self
            .store
            .page_schedule_runs(schedule.id, None, 1)
            .await
            .map_err(store_error)?
            .items
            .into_iter()
            .next();
        let recent_runs = self
            .store
            .recent_schedule_run_statuses(schedule.id, SCHEDULE_RECENT_RUNS)
            .await
            .map_err(store_error)?;
        let overtaken_runs = match &last_run {
            Some(last) => self
                .store
                .overtaken_schedule_runs(last, SCHEDULE_OVERTAKEN_RUNS)
                .await
                .map_err(store_error)?,
            None => Vec::new(),
        };
        // An agent is not told what waits for a person (C12).
        let questions = if self.caller.is_agent() {
            Vec::new()
        } else {
            self.store
                .open_command_questions(Some(schedule.id), self.now())
                .await
                .map_err(store_error)?
        };
        Ok(ScheduleListItem {
            description: describe_in_zone(&schedule.draft.spec, &schedule.draft.timezone),
            schedule,
            last_run,
            recent_runs,
            overtaken_runs,
            questions: questions.into_iter().map(|open| open.question).collect(),
        })
    }
}

/// The reason of a refused allowed command, as a card shows it.
fn refusal(err: ScheduleError) -> String {
    match err {
        ScheduleError::BadAllowedCommand { reason, .. } => reason,
        other => other.to_string(),
    }
}
