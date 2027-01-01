//! The opt-in `automations` toolset: create, list, update, delete and run now (plan 9be2c046).
//!
//! These are thin wrappers over `automation.*`. The guardrails are the daemon's, not this
//! file's: `ot-mcp` connects on the agent path, so `otd` holds what an agent creates disabled and
//! `pending` until the user approves it in an app, refuses full access, caps how many an agent
//! may have, and lets an agent change or delete only what agents created. There is no approve
//! tool, and the agent connection cannot call `automation.approve`.

use std::sync::Arc;

use ot_client::AutomationListItem;
use ot_client::OtApiClient;
use ot_client::domain::{
    AutomationAction, AutomationDraft, AutomationId, AutomationSpec, ChatAccess, Destination,
    IfInterrupted, MisfirePolicy, NewAutomation, Overlap, WhenBusy, Workspace,
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::state::Shared;
use crate::support::{
    Field, Outcome, ToolDef, ToolError, ToolResult, id, non_blank, pretty, tool, wrap,
};

const SHAPES: &str = "`workspace` is {\"kind\":\"checkout\",\"repositoryId\":...,\"checkoutId\":...} \
    (an existing checkout; get ids from list_repositories) or \
    {\"kind\":\"newWorktree\",\"repositoryId\":...,\"baseBranch\":null} (a new git worktree per run). \
    `spec` is {\"kind\":\"atTime\",\"time\":\"09:00\",\"weekdays\":[\"mon\",\"tue\"]}, \
    {\"kind\":\"once\",\"at\":\"2026-12-03T14:00\"} or \
    {\"kind\":\"interval\",\"every\":30,\"unit\":\"minutes\"} (minutes, hours or days) or, for a pattern \
    those cannot say, {\"kind\":\"cron\",\"expression\":\"0 9 1,15 * *\"} (5 fields: minute hour \
    day-of-month month day-of-week; never every minute), read in `timezone` \
    (an IANA name such as Europe/London). `allowedCommands` lists shell commands the run may use \
    without asking, each a pattern such as \"pnpm run social:x-post *\" (literal words, then \
    optionally a last word `*` for any arguments or none; at most 20, one line each, no commas, \
    no `;` `&` `|` backticks or `$(`, no curly quotes, a literal command name first, never a \
    shell); the user reviews them when approving, and only drivers that support it (claude) accept them. \
    `overlap`, what a fire does while a run is still going, is {\"kind\":\"skip\"} (default), \
    {\"kind\":\"queue\"} or {\"kind\":\"parallel\",\"limit\":3} (each run needs a new worktree).";

/// Who makes the automations that something outside starts (plan a499dbeb, A11).
const USER_ONLY: &str = "An automation that a webhook, a new issue (`issueOpened`) or a new pull request \
    (`pullRequestOpened`) starts is made and changed only by the user, in the OpenThrottle app: those \
    `spec` kinds are refused here, so tell the user what to enter there.";

const COMMAND: &str = "Instead of a prompt an automation can run a `command`: one line in the user's \
    login shell, with no agent (driver, model, effort, access, destination, whenBusy, \
    compactBetweenRuns and allowedCommands do not apply). The user approves the line, so keep \
    what it does visible in it or in a script in the repository. In a script `ot step <name> -- \
    <command>` saves a finished step, which a resumed run skips, and `ot ask <name> <question> \
    --choices yes,no` asks the user; OT_EVENT_FILE names a JSON file about what started the run.";

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<Create, _, _>(
            "create_automation",
            format!(
                "Schedule a prompt or a command to run on a clock with nobody watching. Requires idempotencyKey: \
                 retrying with the same key returns the automation the first call made. The automation \
                 is created DISABLED with approvalState \"pending\": the user must approve it in the \
                 OpenThrottle app before it can run, and you cannot approve it yourself. Access is \
                 \"supervised\" (default) or \"autoAcceptEdits\"; auto and fullAccess are refused. At most 10 \
                 automations may be agent-made at once. {USER_ONLY} {COMMAND} {SHAPES}"
            ),
            create,
        ),
        tool::<NoArgs, _, _>(
            "list_automations",
            "List every automation (yours and the user's) with its timing in words, createdVia \
             (\"app\" or \"mcp\"), approvalState and newest run. A run's permissionDenials counts the \
             tool calls it was refused, and refusedCommands names the first few that nobody \
             allowed in time.",
            list,
        ),
        tool::<Update, _, _>(
            "update_automation",
            format!(
                "Change an automation an agent created (createdVia \"mcp\"); the user's own automations \
                 cannot be changed here. Pass id and any fields to change. A change takes the \
                 automation back to disabled and approvalState \"pending\" until the user approves it \
                 again. Passing `command` makes a prompt automation run that command instead, and passing \
                 `prompt` (with `driver`) the reverse. {USER_ONLY} {SHAPES}"
            ),
            update,
        ),
        tool::<IdArgs, _, _>(
            "delete_automation",
            "Delete an automation an agent created (createdVia \"mcp\"). The user's own automations \
             cannot be deleted here.",
            delete,
        ),
        tool::<IdArgs, _, _>(
            "run_automation_now",
            "Run an automation an agent created (createdVia \"mcp\") now, once. Refused while the automation is \
             pending approval; the user's own automations, which include every one that issues or pull \
             requests start, cannot be run here.",
            run_now,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    /// The automation's UUID.
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Create {
    /// A key you choose and reuse when retrying this call.
    idempotency_key: String,
    name: String,
    /// What the agent is asked on every run. Give either this and `driver`, or `command`.
    #[serde(default)]
    prompt: Option<String>,
    /// The agent driver's id, such as "claude".
    #[serde(default)]
    driver: Option<String>,
    /// One shell line to run instead of a prompt.
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    /// "supervised" (default) or "autoAcceptEdits".
    #[serde(default)]
    access: Option<String>,
    /// "newChat" (default) or "chat" (one chat the automation keeps adding turns to).
    #[serde(default)]
    destination: Option<String>,
    /// "queue" (default) or "steer": with destination "chat", what a fire does when the chat is
    /// mid-turn. Steer sends the prompt into the running turn when the agent can take it.
    #[serde(default)]
    when_busy: Option<String>,
    /// Compact the chat right after a run when the next fire would miss the agent's prompt cache
    /// (default true). Only with destination "chat".
    #[serde(default)]
    compact_between_runs: Option<bool>,
    /// Where it runs; see the tool description.
    workspace: Value,
    /// When it fires; see the tool description.
    spec: Value,
    timezone: String,
    /// "runOnce" (default) or "skip": what to do about a missed fire.
    #[serde(default)]
    misfire: Option<String>,
    /// What a fire does while a run is still going; see the tool description.
    #[serde(default)]
    overlap: Option<Value>,
    /// Only with `command`, when a restart cuts it off: "fail" (default) or "resume", which runs it
    /// again without its finished steps.
    #[serde(default)]
    if_interrupted: Option<String>,
    /// Only with `command`, the most access an agent its script starts may have: "supervised"
    /// (default) or "autoAcceptEdits".
    #[serde(default)]
    agent_access: Option<String>,
    /// 1 to 240, default 15; for a command 1 to 1440, default 60.
    #[serde(default)]
    timeout_minutes: Option<u32>,
    /// Shell commands the run may use without asking, such as "pnpm run social:x-post *"; see the
    /// tool description.
    #[serde(default)]
    allowed_commands: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Update {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    driver: Option<String>,
    /// One shell line to run instead of a prompt.
    #[serde(default)]
    command: Option<String>,
    /// null clears it.
    #[serde(default)]
    model: Field<String>,
    /// null clears it.
    #[serde(default)]
    effort: Field<String>,
    #[serde(default)]
    access: Option<String>,
    #[serde(default)]
    destination: Option<String>,
    #[serde(default)]
    when_busy: Option<String>,
    #[serde(default)]
    compact_between_runs: Option<bool>,
    #[serde(default)]
    workspace: Option<Value>,
    #[serde(default)]
    spec: Option<Value>,
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    misfire: Option<String>,
    #[serde(default)]
    overlap: Option<Value>,
    #[serde(default)]
    if_interrupted: Option<String>,
    #[serde(default)]
    agent_access: Option<String>,
    #[serde(default)]
    timeout_minutes: Option<u32>,
    /// Replaces the whole list; [] clears it.
    #[serde(default)]
    allowed_commands: Option<Vec<String>>,
}

fn parse<T: std::str::FromStr>(what: &str, value: &str, valid: &str) -> Result<T, ToolError> {
    value
        .trim()
        .parse()
        .map_err(|_| ToolError::new(format!("unknown {what} {value:?}; valid: {valid}")))
}

fn json_arg<T: serde::de::DeserializeOwned>(what: &str, value: Value) -> Result<T, ToolError> {
    serde_json::from_value(value)
        .map_err(|err| ToolError::new(format!("{what} is not valid: {err}. {SHAPES}")))
}

/// The timing an agent asked for. A trigger from outside (a webhook, a new issue or pull request) is
/// the user's to make (plan 01a2a1b8, W8; plan a499dbeb, A11): it would let an outside sender start a
/// run with a prompt an agent chose, so it is refused here, before the daemon is asked.
fn spec_arg(value: Value) -> Result<AutomationSpec, ToolError> {
    let spec = json_arg::<AutomationSpec>("spec", value)?;
    if spec == AutomationSpec::Webhook {
        return Err(ToolError::new(
            "a webhook automation can only be made by the user, in the app or with `ot`: use a \
             clock timing (atTime, once, interval or cron)",
        ));
    }
    if spec.watches_items() {
        return Err(ToolError::new(
            "an automation that new issues or pull requests start can only be made by the user, in \
             the app: use a clock timing (atTime, once, interval or cron)",
        ));
    }
    Ok(spec)
}

/// `auto` parses too, so the store can refuse it by name.
fn access(value: &str) -> Result<ChatAccess, ToolError> {
    parse("access", value, "supervised, autoAcceptEdits")
}

fn destination(value: &str) -> Result<Destination, ToolError> {
    parse("destination", value, "newChat, chat")
}

fn when_busy(value: &str) -> Result<WhenBusy, ToolError> {
    parse("whenBusy", value, "queue, steer")
}

fn misfire(value: &str) -> Result<MisfirePolicy, ToolError> {
    parse("misfire", value, "runOnce, skip")
}

fn if_interrupted(value: &str) -> Result<IfInterrupted, ToolError> {
    parse("ifInterrupted", value, "fail, resume")
}

/// What `prompt` or `command` make the automation do; `None` when neither is given.
fn action(
    prompt: Option<&str>,
    command: Option<String>,
) -> Result<Option<AutomationAction>, ToolError> {
    match (prompt, command) {
        (Some(_), Some(_)) => Err(ToolError::new(
            "give either a prompt or a command, not both",
        )),
        (Some(_), None) => Ok(Some(AutomationAction::Prompt)),
        (None, Some(command)) => Ok(Some(AutomationAction::Command { command })),
        (None, None) => Ok(None),
    }
}

fn summary(item: &AutomationListItem) -> String {
    let automation = &item.automation;
    format!(
        "{} ({}): {}, {}, approval {}",
        automation.draft.name,
        automation.id,
        item.description,
        if automation.enabled {
            "enabled"
        } else {
            "disabled"
        },
        automation.approval_state,
    )
}

async fn create(shared: Arc<Shared>, args: Create) -> ToolResult {
    let action = action(args.prompt.as_deref(), args.command)?
        .ok_or_else(|| ToolError::new("an automation needs a prompt or a command"))?;
    if action == AutomationAction::Prompt && args.driver.is_none() {
        return Err(ToolError::new("a prompt needs a driver"));
    }
    let timeout_minutes = args
        .timeout_minutes
        .unwrap_or_else(|| action.default_timeout_minutes());
    let draft = AutomationDraft {
        name: args.name,
        prompt: args.prompt.unwrap_or_default(),
        driver: args.driver.unwrap_or_default(),
        model: non_blank(args.model),
        effort: non_blank(args.effort),
        access: args
            .access
            .as_deref()
            .map(access)
            .transpose()?
            .unwrap_or_default(),
        destination: args
            .destination
            .as_deref()
            .map(destination)
            .transpose()?
            .unwrap_or_default(),
        when_busy: args
            .when_busy
            .as_deref()
            .map(when_busy)
            .transpose()?
            .unwrap_or_default(),
        compact_between_runs: args.compact_between_runs.unwrap_or(true),
        workspace: json_arg::<Workspace>("workspace", args.workspace)?,
        spec: spec_arg(args.spec)?,
        timezone: args.timezone,
        misfire: args
            .misfire
            .as_deref()
            .map(misfire)
            .transpose()?
            .unwrap_or_default(),
        action,
        overlap: args
            .overlap
            .map(|value| json_arg::<Overlap>("overlap", value))
            .transpose()?
            .unwrap_or_default(),
        if_interrupted: args
            .if_interrupted
            .as_deref()
            .map(if_interrupted)
            .transpose()?
            .unwrap_or_default(),
        agent_access: args
            .agent_access
            .as_deref()
            .map(access)
            .transpose()?
            .unwrap_or_default(),
        timeout_minutes,
        notify_on_success: false,
        allowed_commands: args.allowed_commands.unwrap_or_default(),
        // An agent leaves worktree retention to the user: the default, editable in the apps.
        keep_worktrees: ot_client::domain::DEFAULT_KEEP_WORKTREES,
        keep_days: None,
        tags: Vec::new(),
    };
    let item = shared
        .client()
        .await?
        .automation_create(NewAutomation {
            id: None,
            draft,
            enabled: false,
            imported_cron: None,
            idempotency_key: Some(args.idempotency_key),
        })
        .await?;
    Ok(Outcome::new(
        format!(
            "Automation {}\nIt waits for the user's approval in the OpenThrottle app and cannot run \
             until then.\n{}",
            summary(&item),
            pretty(&item)
        ),
        wrap("automation", &item)?,
    ))
}

async fn list(shared: Arc<Shared>, _args: NoArgs) -> ToolResult {
    let items = shared.client().await?.automation_list().await?;
    let lines: Vec<String> = items
        .iter()
        .map(|item| {
            let refused = item.last_run.as_ref().and_then(|run| run.refused_line());
            match refused {
                Some(refused) => format!("{}; its newest run was refused {refused}", summary(item)),
                None => summary(item),
            }
        })
        .collect();
    Ok(Outcome::new(
        format!("{} automations\n{}", items.len(), lines.join("\n")),
        wrap("automations", &items)?,
    ))
}

async fn update(shared: Arc<Shared>, args: Update) -> ToolResult {
    let automation_id: AutomationId = id("id", &args.id)?;
    let client = shared.client().await?;
    let mut draft = client
        .automation_get(automation_id)
        .await?
        .filter(|item| item.automation.deleted_at.is_none())
        .ok_or_else(|| ToolError::new(format!("automation not found: {automation_id}")))?
        .automation
        .draft;
    if let Some(name) = args.name {
        draft.name = name;
    }
    if let Some(action) = action(args.prompt.as_deref(), args.command)? {
        // One kind's timeout means little for the other, which allows less or needs more.
        if action.kind() != draft.action.kind() {
            draft.timeout_minutes = action.default_timeout_minutes();
        }
        draft.action = action;
    }
    if let Some(prompt) = args.prompt {
        draft.prompt = prompt;
    }
    if let Some(driver) = args.driver {
        draft.driver = driver;
    }
    match args.model {
        Field::Absent => {}
        Field::Null => draft.model = None,
        Field::Value(model) => draft.model = non_blank(Some(model)),
    }
    match args.effort {
        Field::Absent => {}
        Field::Null => draft.effort = None,
        Field::Value(effort) => draft.effort = non_blank(Some(effort)),
    }
    if let Some(value) = args.access.as_deref() {
        draft.access = access(value)?;
    }
    if let Some(value) = args.destination.as_deref() {
        draft.destination = destination(value)?;
    }
    if let Some(value) = args.when_busy.as_deref() {
        draft.when_busy = when_busy(value)?;
    }
    if let Some(value) = args.compact_between_runs {
        draft.compact_between_runs = value;
    }
    if let Some(workspace) = args.workspace {
        draft.workspace = json_arg("workspace", workspace)?;
    }
    if let Some(spec) = args.spec {
        draft.spec = spec_arg(spec)?;
    }
    if let Some(timezone) = args.timezone {
        draft.timezone = timezone;
    }
    if let Some(value) = args.misfire.as_deref() {
        draft.misfire = misfire(value)?;
    }
    if let Some(value) = args.overlap {
        draft.overlap = json_arg("overlap", value)?;
    }
    if let Some(value) = args.if_interrupted.as_deref() {
        draft.if_interrupted = if_interrupted(value)?;
    }
    if let Some(value) = args.agent_access.as_deref() {
        draft.agent_access = access(value)?;
    }
    if let Some(minutes) = args.timeout_minutes {
        draft.timeout_minutes = minutes;
    }
    if let Some(commands) = args.allowed_commands {
        draft.allowed_commands = commands;
    }
    let item = client.automation_update(automation_id, draft).await?;
    Ok(Outcome::new(
        format!(
            "Updated automation {}\nIt is disabled again and waits for the user's approval.",
            summary(&item)
        ),
        wrap("automation", &item)?,
    ))
}

async fn delete(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let automation_id: AutomationId = id("id", &args.id)?;
    let item = shared
        .client()
        .await?
        .automation_delete(automation_id)
        .await?;
    Ok(Outcome::new(
        format!("Deleted automation {}", summary(&item)),
        json!({ "deleted": true, "id": automation_id }),
    ))
}

async fn run_now(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let automation_id: AutomationId = id("id", &args.id)?;
    let started = shared
        .client()
        .await?
        .automation_run_now(automation_id, None)
        .await?;
    // A command run has no chat.
    let chat_id = started.chat.map(|chat| chat.id);
    Ok(Outcome::new(
        format!(
            "Started a run of automation {automation_id} (run {}{}){}",
            started.run.id,
            chat_id.map_or_else(String::new, |id| format!(", chat {id}")),
            match (started.queued, chat_id) {
                (true, Some(_)) => "; it waits behind a running turn of the same chat",
                (true, None) => "; it waits its turn behind the automation's earlier runs",
                (false, _) => "",
            }
        ),
        json!({
            "run": started.run,
            "chatId": chat_id,
            "queued": started.queued,
        }),
    ))
}

#[cfg(test)]
mod spec_tests {
    use serde_json::json;

    use super::{spec_arg, tools};

    #[test]
    fn a_trigger_from_outside_is_refused_and_a_clock_one_is_not() {
        for kind in ["webhook", "issueOpened", "pullRequestOpened"] {
            assert!(spec_arg(json!({"kind": kind})).is_err(), "{kind}");
        }
        // And the descriptions say so before an agent tries.
        for tool in tools() {
            if !["create_automation", "update_automation"].contains(&tool.name) {
                continue;
            }
            for said in [
                "webhook",
                "issueOpened",
                "pullRequestOpened",
                "only by the user",
            ] {
                assert!(tool.description.contains(said), "{}: {said}", tool.name);
            }
        }
        assert!(spec_arg(json!({"kind": "interval", "every": 30, "unit": "minutes"})).is_ok());
    }
}
