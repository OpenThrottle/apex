//! What the `scheduling.*` methods share: the save-time checks (plan 9be2c046, D13) and the list
//! item a schedule is shown as.

use std::path::PathBuf;

use jsonrpsee::types::ErrorObjectOwned;
use ot_api::domain::{
    CheckoutKind, DriverCapabilities, Schedule, ScheduleDraft, UnixMillis, Workspace,
    describe_in_zone,
};
use ot_api::{
    ApiError, FieldError, RpcResult, SCHEDULE_RECENT_RUNS, ScheduleField, ScheduleListItem,
};
use ot_git::{Git, base_ref};
use ot_schedule::ScheduleError;
use tokio_util::sync::CancellationToken;

use crate::Service;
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
        ScheduleError::BadTimeout { .. } => ScheduleField::Timeout,
        ScheduleError::TooManyAllowedCommands { .. } | ScheduleError::BadAllowedCommand { .. } => {
            ScheduleField::AllowedCommands
        }
        ScheduleError::BadKeepWorktrees { .. } => ScheduleField::KeepWorktrees,
        ScheduleError::BadKeepDays { .. } => ScheduleField::KeepDays,
        ScheduleError::ChatNeedsCheckout => ScheduleField::Destination,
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

        let caps = self.schedule_driver(&draft.driver).await?;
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
        Ok(ScheduleListItem {
            description: describe_in_zone(&schedule.draft.spec, &schedule.draft.timezone),
            schedule,
            last_run,
            recent_runs,
        })
    }
}
