//! The opt-in `scheduling` toolset: create, list, update, delete and run now (plan 9be2c046).
//!
//! These are thin wrappers over `scheduling.*`. The guardrails are the daemon's, not this
//! file's: `ot-mcp` connects on the agent path, so `otd` holds what an agent creates disabled and
//! `pending` until the user approves it in an app, refuses full access, caps how many an agent
//! may have, and lets an agent change or delete only what agents created. There is no approve
//! tool, and the agent connection cannot call `scheduling.approve`.

use std::sync::Arc;

use ot_client::OtApiClient;
use ot_client::ScheduleListItem;
use ot_client::domain::{
    ChatAccess, Destination, MisfirePolicy, NewSchedule, ScheduleDraft, ScheduleId, ScheduleSpec,
    WhenBusy, Workspace,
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
    shell); the user reviews them when approving, and only drivers that support it (claude) accept them.";

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<Create, _, _>(
            "create_scheduled_job",
            format!(
                "Schedule a prompt to run on a clock with nobody watching. Requires idempotencyKey: \
                 retrying with the same key returns the schedule the first call made. The schedule \
                 is created DISABLED with approvalState \"pending\": the user must approve it in the \
                 OpenThrottle app before it can run, and you cannot approve it yourself. Access is \
                 \"supervised\" (default) or \"autoAcceptEdits\"; auto and fullAccess are refused. At most 10 \
                 schedules may be agent-made at once. {SHAPES}"
            ),
            create,
        ),
        tool::<NoArgs, _, _>(
            "list_scheduled_jobs",
            "List every schedule (yours and the user's) with its timing in words, createdVia \
             (\"app\" or \"mcp\"), approvalState and newest run.",
            list,
        ),
        tool::<Update, _, _>(
            "update_scheduled_job",
            format!(
                "Change a schedule an agent created (createdVia \"mcp\"); the user's own schedules \
                 cannot be changed here. Pass id and any fields to change. A change takes the \
                 schedule back to disabled and approvalState \"pending\" until the user approves it \
                 again. {SHAPES}"
            ),
            update,
        ),
        tool::<IdArgs, _, _>(
            "delete_scheduled_job",
            "Delete a schedule an agent created (createdVia \"mcp\"). The user's own schedules \
             cannot be deleted here.",
            delete,
        ),
        tool::<IdArgs, _, _>(
            "run_scheduled_job_now",
            "Run a schedule an agent created (createdVia \"mcp\") now, once. Refused while the schedule is \
             pending approval; the user's own schedules cannot be run here.",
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
    /// The schedule's UUID.
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Create {
    /// A key you choose and reuse when retrying this call.
    idempotency_key: String,
    name: String,
    /// What the agent is asked on every run.
    prompt: String,
    /// The agent driver's id, such as "claude".
    driver: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    /// "supervised" (default) or "autoAcceptEdits".
    #[serde(default)]
    access: Option<String>,
    /// "newChat" (default) or "chat" (one chat the schedule keeps adding turns to).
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
    /// 1 to 240; default 15.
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

/// The timing an agent asked for. A webhook trigger is the user's to make (plan 01a2a1b8, W8):
/// it would let an outside sender start a run with a prompt an agent chose, so it is refused
/// here, before the daemon is asked.
fn spec_arg(value: Value) -> Result<ScheduleSpec, ToolError> {
    let spec = json_arg::<ScheduleSpec>("spec", value)?;
    if spec == ScheduleSpec::Webhook {
        return Err(ToolError::new(
            "a webhook schedule can only be made by the user, in the app or with `ot`: use a \
             clock timing (atTime, once, interval or cron)",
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

fn summary(item: &ScheduleListItem) -> String {
    let schedule = &item.schedule;
    format!(
        "{} ({}): {}, {}, approval {}",
        schedule.draft.name,
        schedule.id,
        item.description,
        if schedule.enabled {
            "enabled"
        } else {
            "disabled"
        },
        schedule.approval_state,
    )
}

async fn create(shared: Arc<Shared>, args: Create) -> ToolResult {
    let draft = ScheduleDraft {
        name: args.name,
        prompt: args.prompt,
        driver: args.driver,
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
        timeout_minutes: args.timeout_minutes.unwrap_or(15),
        notify_on_success: false,
        allowed_commands: args.allowed_commands.unwrap_or_default(),
        // An agent leaves worktree retention to the user: the default, editable in the apps.
        keep_worktrees: ot_client::domain::DEFAULT_KEEP_WORKTREES,
        keep_days: None,
    };
    let item = shared
        .client()
        .await?
        .scheduling_create(NewSchedule {
            id: None,
            draft,
            enabled: false,
            imported_cron: None,
            idempotency_key: Some(args.idempotency_key),
        })
        .await?;
    Ok(Outcome::new(
        format!(
            "Schedule {}\nIt waits for the user's approval in the OpenThrottle app and cannot run \
             until then.\n{}",
            summary(&item),
            pretty(&item)
        ),
        wrap("job", &item)?,
    ))
}

async fn list(shared: Arc<Shared>, _args: NoArgs) -> ToolResult {
    let items = shared.client().await?.scheduling_list().await?;
    let lines: Vec<String> = items.iter().map(summary).collect();
    Ok(Outcome::new(
        format!("{} schedules\n{}", items.len(), lines.join("\n")),
        wrap("jobs", &items)?,
    ))
}

async fn update(shared: Arc<Shared>, args: Update) -> ToolResult {
    let schedule_id: ScheduleId = id("id", &args.id)?;
    let client = shared.client().await?;
    let mut draft = client
        .scheduling_get(schedule_id)
        .await?
        .filter(|item| item.schedule.deleted_at.is_none())
        .ok_or_else(|| ToolError::new(format!("schedule not found: {schedule_id}")))?
        .schedule
        .draft;
    if let Some(name) = args.name {
        draft.name = name;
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
    if let Some(minutes) = args.timeout_minutes {
        draft.timeout_minutes = minutes;
    }
    if let Some(commands) = args.allowed_commands {
        draft.allowed_commands = commands;
    }
    let item = client.scheduling_update(schedule_id, draft).await?;
    Ok(Outcome::new(
        format!(
            "Updated schedule {}\nIt is disabled again and waits for the user's approval.",
            summary(&item)
        ),
        wrap("job", &item)?,
    ))
}

async fn delete(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let schedule_id: ScheduleId = id("id", &args.id)?;
    let item = shared
        .client()
        .await?
        .scheduling_delete(schedule_id)
        .await?;
    Ok(Outcome::new(
        format!("Deleted schedule {}", summary(&item)),
        json!({ "deleted": true, "id": schedule_id }),
    ))
}

async fn run_now(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let schedule_id: ScheduleId = id("id", &args.id)?;
    let started = shared
        .client()
        .await?
        .scheduling_run_now(schedule_id)
        .await?;
    Ok(Outcome::new(
        format!(
            "Started a run of schedule {schedule_id} (run {}, chat {}){}",
            started.run.id,
            started.chat.id,
            if started.queued {
                "; it waits behind a running turn of the same chat"
            } else {
                ""
            }
        ),
        json!({
            "run": started.run,
            "chatId": started.chat.id,
            "queued": started.queued,
        }),
    ))
}

#[cfg(test)]
mod webhook_spec_tests {
    use serde_json::json;

    use super::spec_arg;

    #[test]
    fn a_webhook_timing_is_refused_and_a_clock_one_is_not() {
        assert!(spec_arg(json!({"kind": "webhook"})).is_err());
        assert!(spec_arg(json!({"kind": "interval", "every": 30, "unit": "minutes"})).is_ok());
    }
}
