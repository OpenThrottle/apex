//! What the `automation.*` methods share: the save-time checks (plan 9be2c046, D13) and the list
//! item an automation is shown as.

use std::path::PathBuf;

use jsonrpsee::types::ErrorObjectOwned;
use ot_agents::AllowedCommandForm;
use ot_api::domain::{
    Automation, AutomationAction, AutomationDraft, CheckoutKind, DriverCapabilities,
    PermissionRequest, RuleSpec, UnixMillis, Workspace, describe_in_zone,
};
use ot_api::{
    AUTOMATION_OVERTAKEN_RUNS, AUTOMATION_RECENT_RUNS, AllowedCommandGrant, ApiError,
    AutomationField, AutomationGrantOffer, AutomationGrantScope, AutomationListItem, FieldError,
    RpcResult,
};
use ot_automation::AutomationError;
use ot_git::{Git, base_ref};
use ot_store::StoreError;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::agent_switches::automation_repositories;
use crate::rpc::store_error;

/// The remote a new worktree's base comes from, as the chat runner uses it.
const REMOTE: &str = "origin";

fn field(field: AutomationField, message: impl Into<String>) -> ApiError {
    ApiError::Field(FieldError::new(field, message))
}

/// The field an automation rule is about.
pub(crate) fn automation_error(err: AutomationError) -> ApiError {
    let which = match &err {
        AutomationError::BadTimezone(_) => AutomationField::Timezone,
        AutomationError::BadTime(_)
        | AutomationError::BadDateTime(_)
        | AutomationError::NoWeekdays
        | AutomationError::BadCron(_)
        | AutomationError::CronNeverFires
        | AutomationError::OnceInPast
        | AutomationError::IntervalTooShort { .. }
        | AutomationError::IntervalTooLong { .. }
        | AutomationError::BadName { .. }
        | AutomationError::TooManyNames { .. }
        | AutomationError::CheckOutNeedsNewWorktree
        | AutomationError::ForksNeedCheckOut
        | AutomationError::OutOfRange => AutomationField::Spec,
        AutomationError::TooManyTags { .. } | AutomationError::BadTag { .. } => {
            AutomationField::Tags
        }
        AutomationError::EmptyName => AutomationField::Name,
        AutomationError::EmptyPrompt | AutomationError::UnknownItemField { .. } => {
            AutomationField::Prompt
        }
        AutomationError::EmptyCommand | AutomationError::CommandNotOneLine => {
            AutomationField::Command
        }
        AutomationError::BadOverlapLimit { .. }
        | AutomationError::ParallelNeedsNewWorktree
        | AutomationError::ParallelNeedsNewChat => AutomationField::Overlap,
        AutomationError::BadTimeout { .. } => AutomationField::Timeout,
        AutomationError::TooManyAllowedCommands { .. }
        | AutomationError::BadAllowedCommand { .. } => AutomationField::AllowedCommands,
        AutomationError::BadKeepWorktrees { .. } => AutomationField::KeepWorktrees,
        AutomationError::BadKeepDays { .. } => AutomationField::KeepDays,
        AutomationError::ChatNeedsCheckout | AutomationError::SteerNeedsChat => {
            AutomationField::Destination
        }
        AutomationError::FullAccessNeedsNewWorktree => AutomationField::Access,
        AutomationError::UnknownRepository(_)
        | AutomationError::ArchivedRepository(_)
        | AutomationError::UnknownCheckout(_)
        | AutomationError::CheckoutNotInRepository { .. } => AutomationField::Workspace,
    };
    field(which, err.to_string())
}

pub(crate) fn rejected(err: AutomationError) -> ErrorObjectOwned {
    automation_error(err).into()
}

impl Service {
    /// Check an automation whole, before it is saved or enabled: its own rules, its repository and
    /// checkout, its driver's capabilities and (for a new worktree) that the base branch resolves.
    /// The first wrong field is an [`ApiError::Field`].
    pub(crate) async fn validate_automation(
        &self,
        draft: &AutomationDraft,
        now: UnixMillis,
    ) -> RpcResult<()> {
        ot_automation::validate_draft(draft, now).map_err(rejected)?;
        let repository_id = draft.workspace.repository_id();
        let repository = self
            .store
            .get_repository(repository_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| rejected(AutomationError::UnknownRepository(repository_id)))?;
        if repository.archived_at.is_some() {
            return Err(rejected(AutomationError::ArchivedRepository(repository_id)));
        }
        if let Some(checkout_id) = draft.workspace.checkout_id() {
            let checkout = self
                .store
                .get_checkout(checkout_id)
                .await
                .map_err(store_error)?
                .ok_or_else(|| rejected(AutomationError::UnknownCheckout(checkout_id)))?;
            if checkout.repository_id != repository_id {
                return Err(rejected(AutomationError::CheckoutNotInRepository {
                    repository_id,
                    checkout_id,
                }));
            }
        }

        // A command has no agent to check.
        if draft.action == AutomationAction::Prompt {
            self.check_automation_agent(draft).await?;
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

    /// The part of [`Service::validate_automation`] about the agent a prompt goes to: its driver
    /// must exist and take the draft's model, effort, access and allowed commands.
    async fn check_automation_agent(&self, draft: &AutomationDraft) -> RpcResult<()> {
        let caps = self.automation_driver(&draft.driver).await?;
        if let Some(why) = self
            .agent_refusal(&draft.driver, &automation_repositories(draft))
            .await
            .map_err(store_error)?
        {
            return Err(field(AutomationField::Driver, why).into());
        }
        if let Some(model) = &draft.model
            && !caps.models.iter().any(|option| &option.id == model)
        {
            return Err(field(
                AutomationField::Model,
                format!("{} has no model {model:?}", caps.name),
            )
            .into());
        }
        if let Some(effort) = &draft.effort
            && !caps.efforts.contains(effort)
        {
            return Err(field(
                AutomationField::Effort,
                format!("{} has no effort {effort:?}", caps.name),
            )
            .into());
        }
        if !caps.access_modes.contains(&draft.access) {
            return Err(field(
                AutomationField::Access,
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
                AutomationField::AllowedCommands,
                format!("{} cannot allow shell commands per run", caps.name),
            )
            .into());
        }
        // An entry the driver cannot express, even widened, is refused here too (plan 01a2804e,
        // Q10), so a saved list never holds one the run would drop.
        for entry in &draft.allowed_commands {
            if let Err(reason) = self.driver_form(&draft.driver, entry) {
                return Err(field(
                    AutomationField::AllowedCommands,
                    format!("{entry}: {reason}"),
                )
                .into());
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
            StoreError::from(AutomationError::BadAllowedCommand {
                command: entry.to_owned(),
                reason,
            })
        })
    }

    /// What `command` grants on the driver named `driver`, for the automation editor
    /// (`automation.allowedCommandForms`, plan 01a2804e).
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
            .ok_or_else(|| format!("the automation's driver {driver:?} is unknown"))?;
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

    /// What "Allow on every run of <automation>" offers on `request`, a shell command of a turn
    /// `automation` started (`chat.permission.automationOffer`, plan 01a2804e): each of the request's
    /// scopes that forms an entry the automation's driver can take, narrowest first, or the first
    /// reason none can.
    pub(crate) fn automation_grant_offer(
        &self,
        automation: &Automation,
        request: &PermissionRequest,
    ) -> AutomationGrantOffer {
        let mut scopes = Vec::new();
        let mut refused = None;
        let rules = RuleSpec::scopes_for_request(
            &request.tool,
            &request.input,
            request.blocked_path.as_deref(),
        );
        for rule in rules {
            let entry = match ot_automation::entry_for_rule(&rule) {
                None => continue,
                Some(Ok(entry)) => entry,
                Some(Err(err)) => {
                    refused.get_or_insert_with(|| refusal(err));
                    continue;
                }
            };
            match self.driver_form(&automation.draft.driver, &entry) {
                Ok(form) => scopes.push(AutomationGrantScope {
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
        let max = ot_automation::MAX_ALLOWED_COMMANDS;
        let driver_name = self
            .drivers
            .capabilities()
            .into_iter()
            .find(|caps| caps.id == automation.draft.driver)
            .map_or_else(|| automation.draft.driver.clone(), |caps| caps.name);
        AutomationGrantOffer {
            automation_id: automation.id,
            automation_name: automation.draft.name.clone(),
            driver_name,
            refused: if scopes.is_empty() {
                Some(refused.unwrap_or_else(|| {
                    "no safe entry can be formed for this command; allow it once".to_owned()
                }))
            } else {
                None
            },
            scopes,
            full: automation.draft.allowed_commands.len() >= max,
            max: u32::try_from(max).unwrap_or(u32::MAX),
        }
    }

    async fn automation_driver(&self, driver: &str) -> RpcResult<DriverCapabilities> {
        self.discover_models_briefly(driver).await;
        self.drivers
            .capabilities()
            .into_iter()
            .find(|caps| caps.id == driver)
            .ok_or_else(|| {
                field(
                    AutomationField::Driver,
                    format!("unknown driver {driver:?}"),
                )
                .into()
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
                    AutomationField::Workspace,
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
            field(AutomationField::BaseBranch, message)
        })?;
        Ok(())
    }

    /// An automation as the list shows it.
    pub(crate) async fn automation_item(
        &self,
        automation: Automation,
    ) -> RpcResult<AutomationListItem> {
        let last_run = self
            .store
            .page_automation_runs(automation.id, None, 1)
            .await
            .map_err(store_error)?
            .items
            .into_iter()
            .next();
        let recent_runs = self
            .store
            .recent_automation_run_statuses(automation.id, AUTOMATION_RECENT_RUNS)
            .await
            .map_err(store_error)?;
        let overtaken_runs = match &last_run {
            Some(last) => self
                .store
                .overtaken_automation_runs(last, AUTOMATION_OVERTAKEN_RUNS)
                .await
                .map_err(store_error)?,
            None => Vec::new(),
        };
        // An agent is not told what waits for a person (C12).
        let questions = if self.caller.is_agent() {
            Vec::new()
        } else {
            self.store
                .open_command_questions(Some(automation.id), self.now())
                .await
                .map_err(store_error)?
        };
        let watch = self
            .item_watch_status(&automation)
            .await
            .map_err(store_error)?;
        Ok(AutomationListItem {
            watch,
            description: describe_in_zone(&automation.draft.spec, &automation.draft.timezone),
            automation,
            last_run,
            recent_runs,
            overtaken_runs,
            questions: questions.into_iter().map(|open| open.question).collect(),
        })
    }
}

/// The reason of a refused allowed command, as a card shows it.
fn refusal(err: AutomationError) -> String {
    match err {
        AutomationError::BadAllowedCommand { reason, .. } => reason,
        other => other.to_string(),
    }
}
