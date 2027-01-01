//! The demo daemon's automation runs (plan 9be2c046): a few seeded automations with run history, the
//! `automation.*` methods of [`AppClient`](crate::client::AppClient), a list stream, and the same
//! kind of field errors the real daemon answers with.
//!
//! The fake does not know time zones: it counts fire times in UTC, which is enough to show the
//! editor's preview. The real answer is the daemon's (`ot-automation`).

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::time::Duration;

use ot_client::domain::CheckoutId;
use ot_client::domain::{
    ApprovalState, Automation, AutomationCreatedVia, AutomationDraft, AutomationId, AutomationRun,
    AutomationRunId, AutomationRunStatus, AutomationRunTrigger, AutomationSpec, ChatAccess, ChatId,
    ChatTurnId, CronFields, Destination, IntervalUnit, IssueTrackerKind, MisfirePolicy,
    NewAutomation, RuleKind, RuleSpec, RunSubject, UnixMillis, Weekday, Workspace, describe,
    describe_in_zone,
};
use ot_client::{
    AUTOMATION_RECENT_RUNS, AllowedCommandGrant, AutomationField, AutomationGrantOffer,
    AutomationGrantScope, AutomationListChanged, AutomationListItem, AutomationPreview,
    AutomationRunStarted, AutomationWorktree, AutomationWorktreeSize, AutomationWorktreeState,
    Change, Cursor, FieldError, KeptWorktree, Page, PrunedBranch, RemovedAutomationWorktree,
    RunSubjectName, WorktreeRemoval, automation_runs_limit,
};
use serde_json::Value;
use tokio::sync::mpsc;

use super::MemoryDaemon;
use crate::client::{AutomationListStream, ClientFailure, FailureKind, Fallible};

const MIN: i64 = 60_000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 86_400_000;

/// What the demo daemon holds of automations.
/// The most allowed commands an automation holds, as the daemon's `MAX_ALLOWED_COMMANDS`.
const DEMO_MAX_ALLOWED: usize = 20;

/// The allowed-command entry a scope forms, as `ot_automation::entry_for_rule` does for the cases
/// the demo shows: none for a scope that is no shell command, the reason for one the format
/// refuses (a compound command).
pub(super) fn demo_entry(rule: &RuleSpec) -> Option<Result<String, String>> {
    let entry = match rule.kind {
        RuleKind::ExactCommand => rule.value.clone(),
        RuleKind::Prefix | RuleKind::Command => format!("{} *", rule.value),
        _ => return None,
    };
    let refused = ["&&", "||", ";", "|", "&", "$(", "`", ">", "<"]
        .iter()
        .any(|op| entry.contains(op));
    Some(if refused {
        Err("a shell operator joins several commands; allow each one on its own".to_owned())
    } else {
        Ok(entry)
    })
}

/// What "Allow on every run" offers on a request of `tool` with `input`, on `automation`.
pub(super) fn demo_offer(
    automation: &Automation,
    tool: &str,
    input: &Value,
) -> AutomationGrantOffer {
    let mut refused = None;
    let mut scopes = Vec::new();
    for rule in RuleSpec::scopes_for_request(tool, input, None) {
        match demo_entry(&rule) {
            None => {}
            Some(Ok(entry)) => scopes.push(AutomationGrantScope {
                rule,
                entry,
                effective: None,
            }),
            Some(Err(reason)) => {
                refused.get_or_insert(reason);
            }
        }
    }
    AutomationGrantOffer {
        automation_id: automation.id,
        automation_name: automation.draft.name.clone(),
        driver_name: "Claude Code".to_owned(),
        refused: scopes.is_empty().then(|| {
            refused.unwrap_or_else(|| {
                "no safe entry can be formed for this command; allow it once".to_owned()
            })
        }),
        scopes,
        full: automation.draft.allowed_commands.len() >= DEMO_MAX_ALLOWED,
        max: DEMO_MAX_ALLOWED as u32,
    }
}

/// The demo Antigravity's wider form of `entry`: the native `command(…)` rules the real one would
/// use, which match as a word prefix, so an entry without a trailing ` *` allows any arguments
/// after it. The real Antigravity asks the app over ACP and widens nothing (plan 01a2804e, PR3);
/// no real agent widens an entry now, so the demo keeps this one for the editor's note.
fn demo_widened(driver: &str, entry: &str) -> Option<String> {
    (driver == "antigravity" && !entry.ends_with(" *")).then(|| format!("{entry} *"))
}

#[derive(Debug, Default)]
pub(super) struct AutomationState {
    automations: Vec<Automation>,
    runs: Vec<AutomationRun>,
    /// The per-run worktrees Settings lists, and their sizes in bytes.
    worktrees: Vec<(AutomationWorktree, u64)>,
    next_event: i64,
    list_watchers: Vec<mpsc::UnboundedSender<AutomationListChanged>>,
}

impl AutomationState {
    /// The live automation whose run started `turn` (plan 01a2804e): none for the user's own
    /// follow-up, or a turn no automation started.
    pub(super) fn automation_of_turn(&self, turn: ChatTurnId) -> Option<&Automation> {
        let run = self.runs.iter().find(|r| r.turn_id == Some(turn))?;
        self.automations
            .iter()
            .find(|s| s.id == run.automation_id && s.deleted_at.is_none())
    }

    /// `automation.addAllowedCommand`, as the daemon does it: a listed entry adds nothing, a full
    /// list is refused.
    pub(super) fn add_allowed_command(&mut self, id: AutomationId, entry: &str) -> Fallible<()> {
        let automation = self
            .automations
            .iter_mut()
            .find(|s| s.id == id && s.deleted_at.is_none())
            .ok_or_else(not_found)?;
        let list = &mut automation.draft.allowed_commands;
        if list.iter().any(|e| e == entry) {
            return Ok(());
        }
        if list.len() >= DEMO_MAX_ALLOWED {
            return Err(ClientFailure::new(
                FailureKind::Conflict,
                format!(
                    "This automation already allows {DEMO_MAX_ALLOWED} commands. Remove one in the automation editor."
                ),
            ));
        }
        list.push(entry.to_owned());
        automation.updated_at = UnixMillis::now();
        Ok(())
    }

    fn item(&self, id: AutomationId) -> Option<AutomationListItem> {
        let automation = self.automations.iter().find(|s| s.id == id)?;
        let last_run = self
            .runs
            .iter()
            .filter(|r| r.automation_id == id)
            .max_by_key(|r| (r.created_at, r.id))
            .cloned();
        let mut runs: Vec<_> = self.runs.iter().filter(|r| r.automation_id == id).collect();
        runs.sort_by_key(|r| (r.created_at, r.id));
        let keep = usize::try_from(AUTOMATION_RECENT_RUNS).unwrap_or(usize::MAX);
        let recent_runs = runs
            .iter()
            .skip(runs.len().saturating_sub(keep))
            .map(|r| r.status)
            .collect();
        Some(AutomationListItem {
            description: describe_in_zone(&automation.draft.spec, &automation.draft.timezone),
            automation: automation.clone(),
            last_run,
            recent_runs,
            overtaken_runs: Vec::new(),
            questions: Vec::new(),
            watch: None,
        })
    }
}

/// The page of `runs` after a cursor, as the daemon cuts one.
fn page_of(
    mut runs: Vec<AutomationRun>,
    after: Option<Cursor>,
    limit: Option<u32>,
) -> Fallible<Page<AutomationRun>> {
    let after = after
        .map(|cursor| cursor.decode::<AutomationRunId>())
        .transpose()
        .map_err(|err| ClientFailure::new(FailureKind::Other, err.to_string()))?;
    let limit = automation_runs_limit(limit) as usize;
    if let Some((at, after_id)) = after {
        runs.retain(|r| (Reverse(r.created_at), Reverse(r.id)) > (Reverse(at), Reverse(after_id)));
    }
    let next = (runs.len() > limit)
        .then(|| &runs[limit - 1])
        .map(|r| Cursor::new(r.created_at, r.id));
    runs.truncate(limit);
    Ok(Page { items: runs, next })
}

/// What a run on `item` is about; an automation that issues or pull requests start needs one.
fn item_subject(automation: &Automation, item: Option<String>) -> Fallible<Option<RunSubject>> {
    let repository_id = automation.draft.workspace.repository_id();
    let wanted = |what: &str| ClientFailure::new(FailureKind::Invalid, format!("say which {what}"));
    Ok(match &automation.draft.spec {
        AutomationSpec::IssueOpened { .. } => Some(RunSubject::Issue {
            repository_id,
            tracker: IssueTrackerKind::GitHub,
            key: item.ok_or_else(|| wanted("issue"))?,
            title: String::new(),
            url: String::new(),
        }),
        AutomationSpec::PullRequestOpened { .. } => Some(RunSubject::PullRequest {
            repository_id,
            number: item
                .and_then(|key| key.parse().ok())
                .ok_or_else(|| wanted("pull request"))?,
            title: String::new(),
            url: String::new(),
        }),
        _ => None,
    })
}

fn is_about(subject: &RunSubject, name: &RunSubjectName) -> bool {
    match (subject, name) {
        (RunSubject::Issue { key, url, .. }, RunSubjectName::Text { text }) => {
            key == text.trim_start_matches('#') || url == text
        }
        (
            RunSubject::PullRequest { url, .. } | RunSubject::Url { url },
            RunSubjectName::Text { text },
        ) => url == text,
        (
            RunSubject::Issue {
                repository_id, key, ..
            },
            RunSubjectName::Issue {
                repository_id: on,
                key: wanted,
            },
        ) => repository_id == on && key == wanted,
        (
            RunSubject::PullRequest {
                repository_id,
                number,
                ..
            },
            RunSubjectName::PullRequest {
                repository_id: on,
                number: wanted,
            },
        ) => repository_id == on && number == wanted,
        (RunSubject::Thread { chat_id }, RunSubjectName::Thread { chat_id: wanted }) => {
            chat_id == wanted
        }
        _ => false,
    }
}

fn not_found() -> ClientFailure {
    ClientFailure::new(FailureKind::NotFound, "automation not found")
}

fn field(field: AutomationField, message: &str) -> ClientFailure {
    ClientFailure::field(FieldError::new(field, message))
}

/// Days since 1970-01-01 to weekday, Monday first.
fn weekday_of(days: i64) -> Weekday {
    // 1970-01-01 was a Thursday.
    match (days + 3).rem_euclid(7) {
        0 => Weekday::Mon,
        1 => Weekday::Tue,
        2 => Weekday::Wed,
        3 => Weekday::Thu,
        4 => Weekday::Fri,
        5 => Weekday::Sat,
        _ => Weekday::Sun,
    }
}

/// Days since the epoch of a `YYYY-MM-DD` date.
fn days_of(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    // Howard Hinnant's days-from-civil.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// The civil date (`YYYY-MM-DD`, proleptic Gregorian) `days` after 1970-01-01: the inverse of
/// [`days_of`], so the demo's once automation is always two days out.
fn date_of(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn minutes_of(time: &str) -> Option<i64> {
    let (h, m) = time.split_once(':')?;
    Some(h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?)
}

/// The next fires of `spec` after `now`, soonest first, at most five (in UTC: the fake has no
/// zone database).
fn fires(spec: &AutomationSpec, now: i64) -> Vec<i64> {
    match spec {
        AutomationSpec::Webhook
        | AutomationSpec::IssueOpened { .. }
        | AutomationSpec::PullRequestOpened { .. } => Vec::new(),
        AutomationSpec::AtTime { time, weekdays } => {
            let Some(minutes) = minutes_of(time) else {
                return Vec::new();
            };
            let today = now.div_euclid(DAY);
            (0..15)
                .map(|d| (today + d, (today + d) * DAY + minutes * MIN))
                .filter(|(day, at)| *at > now && weekdays.contains(&weekday_of(*day)))
                .map(|(_, at)| at)
                .take(5)
                .collect()
        }
        AutomationSpec::Once { at } => {
            let Some((date, time)) = at.split_once('T') else {
                return Vec::new();
            };
            match (days_of(date), minutes_of(time)) {
                (Some(days), Some(minutes)) => Some(days * DAY + minutes * MIN)
                    .filter(|t| *t > now)
                    .into_iter()
                    .collect(),
                _ => Vec::new(),
            }
        }
        AutomationSpec::Interval { every, unit } => {
            let step = i64::from(*every) * unit.millis();
            (1..=5).map(|k| now + k * step).collect()
        }
        AutomationSpec::Cron { expression } => {
            let Ok(fields) = CronFields::parse(expression) else {
                return Vec::new();
            };
            let first = now.div_euclid(MIN) + 1;
            (first..first + 60 * 24 * 40)
                .filter(|minute| {
                    let day = minute.div_euclid(24 * 60);
                    let of_day = minute.rem_euclid(24 * 60);
                    let (month, day_of_month) = month_and_day(day);
                    let weekday = (day + 4).rem_euclid(7);
                    fields.allows_day(month, day_of_month, u8::try_from(weekday).unwrap_or(0))
                        && fields.hours & (1 << (of_day / 60)) != 0
                        && fields.minutes & (1 << (of_day % 60)) != 0
                })
                .map(|minute| minute * MIN)
                .take(5)
                .collect()
        }
    }
}

/// The month (1 to 12) and day of the month of `days` since 1970-01-01.
fn month_and_day(days: i64) -> (u8, u8) {
    let date = date_of(days);
    let mut parts = date.split('-').skip(1);
    let mut number = || parts.next().and_then(|p| p.parse().ok()).unwrap_or(1);
    (number(), number())
}

/// The checks the daemon's `preview` makes of a timing.
fn check_spec(spec: &AutomationSpec, timezone: &str, now: i64) -> Result<(), ClientFailure> {
    if timezone != "UTC" && !timezone.contains('/') {
        return Err(field(
            AutomationField::Timezone,
            &format!("{timezone:?} is not an IANA time zone, such as Europe/London"),
        ));
    }
    match spec {
        AutomationSpec::AtTime { time, weekdays } => {
            if minutes_of(time).is_none() {
                return Err(field(AutomationField::Spec, "the time must be HH:MM"));
            }
            if weekdays.is_empty() {
                return Err(field(AutomationField::Spec, "pick at least one weekday"));
            }
        }
        AutomationSpec::Once { .. } => {
            if fires(spec, now).is_empty() {
                return Err(field(AutomationField::Spec, "that time is in the past"));
            }
        }
        AutomationSpec::Interval { every, unit } => {
            let minutes = i64::from(*every) * unit.millis() / MIN;
            if minutes < 5 {
                return Err(field(
                    AutomationField::Spec,
                    "an interval is at least 5 minutes",
                ));
            }
            if minutes > 7 * 24 * 60 {
                return Err(field(
                    AutomationField::Spec,
                    "an interval is at most 7 days",
                ));
            }
        }
        AutomationSpec::Cron { expression } => {
            CronFields::parse(expression)
                .map_err(|err| field(AutomationField::Spec, &err.to_string()))?;
            if fires(spec, now).is_empty() {
                return Err(field(
                    AutomationField::Spec,
                    "that cron expression never fires",
                ));
            }
        }
        AutomationSpec::Webhook
        | AutomationSpec::IssueOpened { .. }
        | AutomationSpec::PullRequestOpened { .. } => {}
    }
    Ok(())
}

impl MemoryDaemon {
    pub(super) fn seed_automations(&self) {
        let now = UnixMillis::now().0;
        let apex = ot_client::domain::RepositoryId::from(super::id(5_001));
        let mut state = self.state();
        // The demo's checkouts (the chat composer's) are the ones an automation can use.
        let apex_primary = state
            .chat
            .checkouts()
            .iter()
            .find(|c| c.repository_id == apex && c.kind == ot_client::domain::CheckoutKind::Primary)
            .map(|c| c.id);
        let draft = |name: &str,
                     prompt: &str,
                     workspace: Workspace,
                     destination: Destination,
                     access: ChatAccess,
                     spec: AutomationSpec,
                     timezone: &str| AutomationDraft {
            name: name.to_owned(),
            prompt: prompt.to_owned(),
            driver: "claude".to_owned(),
            model: Some("opus".to_owned()),
            effort: Some("medium".to_owned()),
            access,
            destination,
            when_busy: Default::default(),
            compact_between_runs: true,
            workspace,
            spec,
            timezone: timezone.to_owned(),
            misfire: MisfirePolicy::RunOnce,
            action: Default::default(),
            overlap: Default::default(),
            if_interrupted: Default::default(),
            agent_access: Default::default(),
            timeout_minutes: 15,
            notify_on_success: false,
            allowed_commands: Vec::new(),
            keep_worktrees: 5,
            keep_days: None,
            tags: Vec::new(),
        };
        let mut automations = vec![
            (
                draft(
                    "Daily digest",
                    "Summarize yesterday's commits and open pull requests, and list anything that needs me.",
                    Workspace::NewWorktree {
                        repository_id: apex,
                        base_branch: None,
                        additional_repositories: Vec::new(),
                    },
                    Destination::NewChat,
                    ChatAccess::FullAccess,
                    AutomationSpec::AtTime {
                        time: "09:00".to_owned(),
                        weekdays: Weekday::WEEKDAYS.to_vec(),
                    },
                    "Europe/London",
                ),
                true,
                None,
            ),
            (
                draft(
                    "Dependency check",
                    "Run cargo deny check and cargo outdated, and say what changed since last time.",
                    apex_primary.map_or(
                        Workspace::NewWorktree {
                            repository_id: apex,
                            base_branch: None,
                            additional_repositories: Vec::new(),
                        },
                        |checkout_id| Workspace::Checkout {
                            repository_id: apex,
                            checkout_id,
                        },
                    ),
                    Destination::Chat,
                    ChatAccess::AutoAcceptEdits,
                    AutomationSpec::Interval {
                        every: 6,
                        unit: IntervalUnit::Hours,
                    },
                    "Europe/London",
                ),
                true,
                None,
            ),
            (
                draft(
                    "Release notes",
                    "Draft the release notes for the tag that went out today.",
                    Workspace::NewWorktree {
                        repository_id: apex,
                        base_branch: Some("main".to_owned()),
                        additional_repositories: Vec::new(),
                    },
                    Destination::NewChat,
                    ChatAccess::Supervised,
                    AutomationSpec::Once {
                        at: format!("{}T14:00", date_of(now.div_euclid(DAY) + 2)),
                    },
                    "Europe/London",
                ),
                true,
                None,
            ),
            (
                draft(
                    "Nightly sweep (v1)",
                    "Sweep stale branches.",
                    Workspace::NewWorktree {
                        repository_id: apex,
                        base_branch: None,
                        additional_repositories: Vec::new(),
                    },
                    Destination::NewChat,
                    ChatAccess::Supervised,
                    AutomationSpec::Interval {
                        every: 1,
                        unit: IntervalUnit::Days,
                    },
                    "Europe/London",
                ),
                false,
                Some("0 3 1 * *".to_owned()),
            ),
            // Made by an agent over MCP and waiting for the user's approval.
            (
                draft(
                    "Triage new issues",
                    "List the issues opened since yesterday and label each one.",
                    apex_primary.map_or(
                        Workspace::NewWorktree {
                            repository_id: apex,
                            base_branch: None,
                            additional_repositories: Vec::new(),
                        },
                        |checkout_id| Workspace::Checkout {
                            repository_id: apex,
                            checkout_id,
                        },
                    ),
                    Destination::NewChat,
                    ChatAccess::Supervised,
                    AutomationSpec::AtTime {
                        time: "08:30".to_owned(),
                        weekdays: Weekday::WEEKDAYS.to_vec(),
                    },
                    "Europe/London",
                ),
                false,
                None,
            ),
        ];
        // "Dependency check" runs on the demo's Antigravity with two allowed commands, one of
        // which Antigravity widens, so the editor's notes have data (plan 01a2804e).
        if let Some((check, ..)) = automations.get_mut(1) {
            check.driver = "antigravity".to_owned();
            check.model = Some("gemini-3-pro".to_owned());
            check.allowed_commands = vec![
                "cargo deny check *".to_owned(),
                "cargo outdated --workspace".to_owned(),
            ];
        }
        let automation_chats: Vec<(ChatId, ChatTurnId)> = state
            .chat
            .chats()
            .iter()
            .filter_map(|chat| {
                let turn = state.chat.turns().iter().find(|t| t.chat_id == chat.id)?;
                Some((chat.id, turn.id))
            })
            .take(3)
            .collect();
        let mut runs = Vec::new();
        for (n, (draft, enabled, imported_cron)) in automations.drain(..).enumerate() {
            let created = now - (10 - n as i64) * DAY;
            let id = AutomationId::from(super::id(6_000 + n as u128));
            let agent_made = n == 4;
            let next = enabled
                .then(|| fires(&draft.spec, now).first().copied())
                .flatten();
            state.automation.automations.push(Automation {
                id,
                draft,
                chat_id: None,
                anchor_at: UnixMillis(created),
                enabled,
                next_fire_at: next.map(UnixMillis),
                last_fired_at: None,
                imported_cron,
                created_via: if agent_made {
                    AutomationCreatedVia::Mcp
                } else {
                    AutomationCreatedVia::App
                },
                approval_state: if agent_made {
                    ApprovalState::Pending
                } else {
                    ApprovalState::Approved
                },
                deleted_at: None,
                created_at: UnixMillis(created),
                updated_at: UnixMillis(created),
            });
            if n == 0 {
                let run = |k: i64,
                           status: AutomationRunStatus,
                           trigger: AutomationRunTrigger,
                           chat: Option<(ChatId, ChatTurnId)>,
                           outcome: Option<&str>| {
                    let at = now - k * DAY - 15 * HOUR;
                    AutomationRun {
                        id: AutomationRunId::from(super::id(6_100 + k as u128)),
                        automation_id: id,
                        trigger,
                        status,
                        chat_id: chat.map(|c| c.0),
                        turn_id: chat.map(|c| c.1),
                        checkout_id: None,
                        checkout_path: chat.map(|_| {
                            "/Users/demo/.openthrottle/worktrees/apex/automation/daily-digest"
                                .to_owned()
                        }),
                        scheduled_for: UnixMillis(at),
                        outcome: outcome.map(str::to_owned),
                        usage_limit_window: None,
                        usage_limit_resets_at: None,
                        created_at: UnixMillis(at),
                        started_at: chat.map(|_| UnixMillis(at + 2_000)),
                        finished_at: chat.map(|_| UnixMillis(at + 2 * MIN + 14_000)),
                        resume_of: None,
                        held_reason: None,
                        permission_denials: 0,
                        refused_commands: Vec::new(),
                        cost_usd: None,
                        quiet: false,
                        queued_reason: None,
                        command: None,
                        subject: None,
                        tags: Vec::new(),
                    }
                };
                runs.push(run(
                    1,
                    AutomationRunStatus::Completed,
                    AutomationRunTrigger::Schedule,
                    automation_chats.first().copied(),
                    None,
                ));
                runs.push(run(
                    2,
                    AutomationRunStatus::Failed,
                    AutomationRunTrigger::Schedule,
                    automation_chats.get(1).copied(),
                    Some("the agent exited with an error"),
                ));
                runs.push(run(
                    3,
                    AutomationRunStatus::Skipped,
                    AutomationRunTrigger::CatchUp,
                    None,
                    Some("missed while the Mac slept or otd was off"),
                ));
                runs.push(run(
                    4,
                    AutomationRunStatus::Completed,
                    AutomationRunTrigger::RunNow,
                    automation_chats.get(2).copied(),
                    None,
                ));
            }
        }
        // The demo thread waiting on a shell prompt is a run of "Release notes", started with Run
        // now and still going, so its card offers "Allow on every run of Release notes" (plan
        // 01a2804e).
        let waiting = state
            .chat
            .chats()
            .iter()
            .find(|c| c.title.starts_with("Run the sqlx migrations"))
            .and_then(|chat| {
                let turn = state.chat.turns().iter().find(|t| t.chat_id == chat.id)?;
                Some((chat.id, turn.id, turn.created_at))
            });
        if let (Some((chat_id, turn_id, at)), Some(automation)) =
            (waiting, state.automation.automations.get(2))
        {
            runs.push(AutomationRun {
                id: AutomationRunId::from(super::id(6_150)),
                automation_id: automation.id,
                trigger: AutomationRunTrigger::RunNow,
                status: AutomationRunStatus::Running,
                chat_id: Some(chat_id),
                turn_id: Some(turn_id),
                checkout_id: None,
                checkout_path: None,
                scheduled_for: at,
                outcome: None,
                usage_limit_window: None,
                usage_limit_resets_at: None,
                created_at: at,
                started_at: Some(at),
                finished_at: None,
                resume_of: None,
                held_reason: None,
                permission_denials: 0,
                refused_commands: Vec::new(),
                cost_usd: None,
                quiet: false,
                queued_reason: None,
                command: None,
                subject: None,
                tags: Vec::new(),
            });
            let release = automation.id;
            state.chat.mark_automations(&[chat_id], release);
        }
        // Four worktrees of the first automation: two clean, one with changes, one with unpushed
        // commits.
        let first_automation = state.automation.automations[0].id;
        let apex_name = "apex".to_owned();
        let worktrees: Vec<(AutomationWorktree, u64)> = runs
            .iter()
            .filter(|r| r.checkout_path.is_some())
            .enumerate()
            .map(|(k, run)| {
                let (state, dirty, unpushed) = match k {
                    1 => (AutomationWorktreeState::Dirty, true, false),
                    2 => (AutomationWorktreeState::Unpushed, false, true),
                    _ => (AutomationWorktreeState::Clean, false, false),
                };
                let checkout_id = CheckoutId::from(super::id(6_200 + k as u128));
                (
                    AutomationWorktree {
                        checkout_id,
                        path: format!(
                            "/Users/demo/.openthrottle/worktrees/apex/automation/daily-digest-{k}"
                        ),
                        branch: Some(format!("automation/daily-digest/2026120{}-0900", k + 1)),
                        repository_id: apex,
                        repository_name: apex_name.clone(),
                        automation_id: first_automation,
                        automation_name: Some("Daily digest".to_owned()),
                        run_id: run.id,
                        run_status: run.status,
                        run_at: run.started_at.unwrap_or(run.created_at),
                        chat_id: run.chat_id,
                        state,
                        dirty,
                        unpushed,
                        in_use: false,
                        thread_checkout_ids: Vec::new(),
                    },
                    (k as u64 + 1) * 48_000_000,
                )
            })
            .collect();
        state.automation.worktrees = worktrees;
        state.automation.runs = runs;
        // The chats the runs made carry the "Automations" marker.
        let first = state.automation.automations[0].id;
        let marked: Vec<ChatId> = state
            .automation
            .runs
            .iter()
            .filter(|r| r.automation_id == first)
            .filter_map(|r| r.chat_id)
            .collect();
        state.chat.mark_automations(&marked, first);
    }

    /// Tell the list's followers about `id`, and the entity stream.
    pub(super) fn automation_changed(state: &mut super::State, id: AutomationId) {
        if let Some(item) = state.automation.item(id) {
            state.automation.next_event += 1;
            let change = AutomationListChanged {
                event_id: state.automation.next_event,
                item,
            };
            state
                .automation
                .list_watchers
                .retain(|w| w.send(change.clone()).is_ok());
        }
        Self::publish(state, Change::AutomationChanged(id));
    }

    pub(super) fn automation_worktrees_now(&self) -> Vec<AutomationWorktree> {
        let mut rows: Vec<AutomationWorktree> = self
            .state()
            .automation
            .worktrees
            .iter()
            .map(|(row, _)| row.clone())
            .collect();
        rows.sort_by_key(|row| Reverse(row.run_at));
        rows
    }

    pub(super) fn automation_worktree_sizes_now(
        &self,
        ids: &[CheckoutId],
    ) -> Vec<AutomationWorktreeSize> {
        let state = self.state();
        ids.iter()
            .filter_map(|id| {
                let (_, bytes) = state
                    .automation
                    .worktrees
                    .iter()
                    .find(|(row, _)| row.checkout_id == *id)?;
                Some(AutomationWorktreeSize {
                    checkout_id: *id,
                    bytes: Some(*bytes),
                    capped: false,
                })
            })
            .collect()
    }

    /// Remove worktrees as the daemon does: one that needs a confirm stays unless `force`.
    pub(super) fn remove_automation_worktrees_now(
        &self,
        ids: &[CheckoutId],
        force: bool,
    ) -> WorktreeRemoval {
        let mut state = self.state();
        let mut report = WorktreeRemoval::default();
        for id in ids {
            let Some(at) = state
                .automation
                .worktrees
                .iter()
                .position(|(row, _)| row.checkout_id == *id)
            else {
                continue;
            };
            let row = state.automation.worktrees[at].0.clone();
            if row.in_use || (row.state.needs_confirm() && !force) {
                report.kept.push(KeptWorktree {
                    checkout_id: row.checkout_id,
                    path: row.path,
                    reason: if row.in_use {
                        "a run is working in it".to_owned()
                    } else {
                        "has uncommitted changes".to_owned()
                    },
                });
                continue;
            }
            state.automation.worktrees.remove(at);
            report.removed.push(RemovedAutomationWorktree {
                checkout_id: row.checkout_id,
                path: row.path,
                branch_deleted: !row.unpushed,
                branch: row.branch,
            });
        }
        report
    }

    /// Every clean one, or only `automation`'s.
    pub(super) fn remove_clean_automation_worktrees_now(
        &self,
        automation: Option<AutomationId>,
    ) -> WorktreeRemoval {
        let clean: Vec<CheckoutId> = self
            .state()
            .automation
            .worktrees
            .iter()
            .filter(|(row, _)| {
                !row.in_use
                    && !row.state.needs_confirm()
                    && automation.is_none_or(|id| row.automation_id == id)
            })
            .map(|(row, _)| row.checkout_id)
            .collect();
        self.remove_automation_worktrees_now(&clean, false)
    }

    pub(super) fn prune_automation_branches_now(&self) -> Vec<PrunedBranch> {
        Vec::new()
    }

    pub(super) fn automations_now(&self) -> Vec<AutomationListItem> {
        let state = self.state();
        let mut ids: Vec<(Reverse<i64>, Reverse<AutomationId>)> = state
            .automation
            .automations
            .iter()
            .filter(|s| s.deleted_at.is_none())
            .map(|s| (Reverse(s.created_at.0), Reverse(s.id)))
            .collect();
        ids.sort();
        ids.into_iter()
            .filter_map(|(_, Reverse(id))| state.automation.item(id))
            .collect()
    }

    pub(super) fn automation_get_now(&self, id: AutomationId) -> Option<AutomationListItem> {
        self.state().automation.item(id)
    }

    /// The automation as the daemon has it (for tests).
    #[must_use]
    pub fn automation_now(&self, id: AutomationId) -> Option<AutomationListItem> {
        self.automation_get_now(id)
    }

    /// Every automation's id, newest first (for tests).
    #[must_use]
    pub fn automation_ids(&self) -> Vec<AutomationId> {
        self.automations_now()
            .iter()
            .map(|i| i.automation.id)
            .collect()
    }

    /// The automations (not deleted) with this name, for tests.
    #[must_use]
    pub fn automations_named(&self, name: &str) -> Vec<AutomationListItem> {
        self.automations_now()
            .into_iter()
            .filter(|i| i.automation.draft.name == name)
            .collect()
    }

    /// Every run of an automation, newest first (for tests).
    #[must_use]
    pub fn automation_runs_now(&self, id: AutomationId) -> Vec<AutomationRun> {
        let state = self.state();
        let mut runs: Vec<AutomationRun> = state
            .automation
            .runs
            .iter()
            .filter(|r| r.automation_id == id)
            .map(|run| {
                // As the store does: a run carries its turn's cost.
                let mut run = run.clone();
                run.cost_usd = run
                    .turn_id
                    .and_then(|turn| state.chat.turns().iter().find(|t| t.id == turn)?.cost_usd);
                run
            })
            .collect();
        drop(state);
        runs.sort_by_key(|r| (Reverse(r.created_at), Reverse(r.id)));
        runs
    }

    /// The checks `automation.create` and `update` make, in the daemon's words.
    fn check_draft(&self, draft: &AutomationDraft, now: i64) -> Result<(), ClientFailure> {
        if draft.name.trim().is_empty() {
            return Err(field(AutomationField::Name, "give the automation a name"));
        }
        let longest = match draft.command() {
            Some(command) if command.trim().is_empty() => {
                return Err(field(AutomationField::Command, "write the command it runs"));
            }
            Some(_) => 1440,
            None if draft.prompt.trim().is_empty() => {
                return Err(field(AutomationField::Prompt, "write the prompt it runs"));
            }
            None => 240,
        };
        if !(1..=longest).contains(&draft.timeout_minutes) {
            return Err(field(
                AutomationField::Timeout,
                &format!("the timeout is 1 to {longest} minutes"),
            ));
        }
        check_spec(&draft.spec, &draft.timezone, now)?;
        let state = self.state();
        let repository = draft.workspace.repository_id();
        if !state.repositories.iter().any(|r| r.id == repository) {
            return Err(field(
                AutomationField::Workspace,
                "that repository is unknown",
            ));
        }
        match &draft.workspace {
            Workspace::Checkout { checkout_id, .. } => {
                let known = state
                    .chat
                    .checkouts()
                    .iter()
                    .find(|c| c.id == *checkout_id)
                    .is_some_and(|c| c.repository_id == repository);
                if !known {
                    return Err(field(
                        AutomationField::Workspace,
                        "that checkout is not one of the repository's",
                    ));
                }
                if draft.access == ChatAccess::FullAccess {
                    return Err(field(
                        AutomationField::Access,
                        "full access needs a new worktree per run",
                    ));
                }
            }
            Workspace::NewWorktree { base_branch, .. } => {
                if draft.destination == Destination::Chat {
                    return Err(field(
                        AutomationField::Workspace,
                        "an automation that continues one chat needs an existing checkout",
                    ));
                }
                if let Some(branch) = base_branch
                    && branch == "missing"
                {
                    return Err(field(
                        AutomationField::BaseBranch,
                        &format!("no branch named {branch}"),
                    ));
                }
            }
        }
        Ok(())
    }

    pub(super) fn automation_create_now(&self, new: NewAutomation) -> Fallible<AutomationListItem> {
        let now = UnixMillis::now().0;
        self.check_draft(&new.draft, now)?;
        let id = new.id.unwrap_or_else(AutomationId::new_v7);
        let mut state = self.state();
        let next = new
            .enabled
            .then(|| fires(&new.draft.spec, now).first().copied())
            .flatten();
        state.automation.automations.push(Automation {
            id,
            draft: new.draft,
            chat_id: None,
            anchor_at: UnixMillis(now),
            enabled: new.enabled,
            next_fire_at: next.map(UnixMillis),
            last_fired_at: None,
            imported_cron: new.imported_cron,
            created_via: AutomationCreatedVia::App,
            approval_state: ApprovalState::Approved,
            deleted_at: None,
            created_at: UnixMillis(now),
            updated_at: UnixMillis(now),
        });
        Self::automation_changed(&mut state, id);
        state.automation.item(id).ok_or_else(not_found)
    }

    pub(super) fn automation_update_now(
        &self,
        id: AutomationId,
        draft: AutomationDraft,
    ) -> Fallible<AutomationListItem> {
        let now = UnixMillis::now().0;
        self.check_draft(&draft, now)?;
        let mut state = self.state();
        let automation = state
            .automation
            .automations
            .iter_mut()
            .find(|s| s.id == id && s.deleted_at.is_none())
            .ok_or_else(not_found)?;
        automation.next_fire_at = automation
            .enabled
            .then(|| fires(&draft.spec, now).first().copied().map(UnixMillis))
            .flatten();
        automation.draft = draft;
        automation.anchor_at = UnixMillis(now);
        automation.updated_at = UnixMillis(now);
        Self::automation_changed(&mut state, id);
        state.automation.item(id).ok_or_else(not_found)
    }

    pub(super) fn automation_set_enabled_now(
        &self,
        id: AutomationId,
        enabled: bool,
    ) -> Fallible<AutomationListItem> {
        let now = UnixMillis::now().0;
        let mut state = self.state();
        let automation = state
            .automation
            .automations
            .iter_mut()
            .find(|s| s.id == id && s.deleted_at.is_none())
            .ok_or_else(not_found)?;
        if enabled && automation.approval_state == ApprovalState::Pending {
            return Err(field(
                AutomationField::Spec,
                "approve this automation to switch it on: an agent made it",
            ));
        }
        if enabled && automation.imported_cron.is_some() {
            return Err(field(
                AutomationField::Spec,
                "set a new timing first: this one was imported from a cron the app cannot read",
            ));
        }
        automation.enabled = enabled;
        automation.next_fire_at = enabled
            .then(|| {
                fires(&automation.draft.spec, now)
                    .first()
                    .copied()
                    .map(UnixMillis)
            })
            .flatten();
        automation.updated_at = UnixMillis(now);
        Self::automation_changed(&mut state, id);
        state.automation.item(id).ok_or_else(not_found)
    }

    /// The user accepts an automation an agent made: it is enabled and gets its next fire.
    pub(super) fn automation_approve_now(&self, id: AutomationId) -> Fallible<AutomationListItem> {
        let now = UnixMillis::now().0;
        let mut state = self.state();
        let automation = state
            .automation
            .automations
            .iter_mut()
            .find(|s| s.id == id && s.deleted_at.is_none())
            .ok_or_else(not_found)?;
        automation.approval_state = ApprovalState::Approved;
        automation.enabled = true;
        automation.anchor_at = UnixMillis(now);
        automation.next_fire_at = fires(&automation.draft.spec, now)
            .first()
            .copied()
            .map(UnixMillis);
        automation.updated_at = UnixMillis(now);
        Self::automation_changed(&mut state, id);
        state.automation.item(id).ok_or_else(not_found)
    }

    pub(super) fn automation_duplicate_now(
        &self,
        id: AutomationId,
    ) -> Fallible<AutomationListItem> {
        let now = UnixMillis::now().0;
        let mut state = self.state();
        let original = state
            .automation
            .automations
            .iter()
            .find(|s| s.id == id && s.deleted_at.is_none())
            .cloned()
            .ok_or_else(not_found)?;
        let copy_id = AutomationId::new_v7();
        let mut draft = original.draft;
        draft.name = format!("{} (copy)", draft.name);
        state.automation.automations.push(Automation {
            id: copy_id,
            draft,
            chat_id: None,
            anchor_at: UnixMillis(now),
            enabled: false,
            next_fire_at: None,
            last_fired_at: None,
            imported_cron: original.imported_cron,
            created_via: AutomationCreatedVia::App,
            approval_state: ApprovalState::Approved,
            deleted_at: None,
            created_at: UnixMillis(now),
            updated_at: UnixMillis(now),
        });
        Self::automation_changed(&mut state, copy_id);
        state.automation.item(copy_id).ok_or_else(not_found)
    }

    pub(super) fn automation_delete_now(&self, id: AutomationId) -> Fallible<AutomationListItem> {
        let now = UnixMillis::now();
        let mut state = self.state();
        let automation = state
            .automation
            .automations
            .iter_mut()
            .find(|s| s.id == id && s.deleted_at.is_none())
            .ok_or_else(not_found)?;
        automation.deleted_at = Some(now);
        automation.enabled = false;
        automation.next_fire_at = None;
        Self::automation_changed(&mut state, id);
        state.automation.item(id).ok_or_else(not_found)
    }

    pub(super) fn automation_run_now_now(
        &self,
        id: AutomationId,
        item: Option<String>,
    ) -> Fallible<AutomationRunStarted> {
        let now = UnixMillis::now();
        let run_id = AutomationRunId::new_v7();
        let (chat, turn) = {
            let mut state = self.state();
            let automation = state
                .automation
                .automations
                .iter()
                .find(|s| s.id == id && s.deleted_at.is_none())
                .cloned()
                .ok_or_else(not_found)?;
            let subject = item_subject(&automation, item)?;
            let (chat, turn) = state.chat.automation_turn(
                &automation.draft.name,
                &automation.draft.prompt,
                id,
                now,
            );
            state.automation.runs.push(AutomationRun {
                id: run_id,
                automation_id: id,
                trigger: AutomationRunTrigger::RunNow,
                status: AutomationRunStatus::Running,
                chat_id: Some(chat.id),
                turn_id: Some(turn.id),
                checkout_id: None,
                checkout_path: None,
                scheduled_for: now,
                outcome: None,
                usage_limit_window: None,
                usage_limit_resets_at: None,
                created_at: now,
                started_at: Some(now),
                finished_at: None,
                resume_of: None,
                held_reason: None,
                permission_denials: 0,
                refused_commands: Vec::new(),
                cost_usd: None,
                quiet: false,
                queued_reason: None,
                command: None,
                subject,
                tags: automation.draft.tags.clone(),
            });
            Self::automation_changed(&mut state, id);
            Self::publish(&mut state, Change::AutomationRunChanged(id));
            (chat, turn)
        };
        // The run settles a little later, as a turn would.
        let daemon = self.clone();
        let step = Duration::from_millis(
            self.inner
                .chat_step_ms
                .load(std::sync::atomic::Ordering::SeqCst)
                .saturating_mul(10),
        );
        tokio::spawn(async move {
            tokio::time::sleep(step).await;
            let mut state = daemon.state();
            let finished = UnixMillis::now();
            if let Some(run) = state.automation.runs.iter_mut().find(|r| r.id == run_id) {
                run.status = AutomationRunStatus::Completed;
                run.finished_at = Some(finished);
            }
            Self::automation_changed(&mut state, id);
            Self::publish(&mut state, Change::AutomationRunChanged(id));
        });
        let run = self
            .state()
            .automation
            .runs
            .iter()
            .find(|r| r.id == run_id)
            .cloned()
            .ok_or_else(not_found)?;
        Ok(AutomationRunStarted {
            run,
            chat: Some(chat),
            turn: Some(turn),
            queued: false,
        })
    }

    pub(super) fn automation_runs_page(
        &self,
        id: AutomationId,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> Fallible<Page<AutomationRun>> {
        page_of(self.automation_runs_now(id), after, limit)
    }

    /// Every automation's runs about `subject` and with `tag`, newest first.
    pub(super) fn automation_runs_where_page(
        &self,
        subject: Option<&RunSubjectName>,
        tag: Option<&str>,
        after: Option<Cursor>,
        limit: u32,
    ) -> Fallible<Page<AutomationRun>> {
        let mut runs = self.state().automation.runs.clone();
        runs.retain(|run| {
            subject.is_none_or(|name| run.subject.as_ref().is_some_and(|s| is_about(s, name)))
                && tag.is_none_or(|tag| run.tags.iter().any(|t| t == tag))
        });
        runs.sort_by_key(|run| (Reverse(run.created_at), Reverse(run.id)));
        page_of(runs, after, Some(limit))
    }

    pub(super) fn automation_run_tags_now(&self) -> Vec<String> {
        let state = self.state();
        let tags = state.automation.runs.iter().flat_map(|run| &run.tags);
        tags.cloned().collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// `automation.allowedCommandForms`, as the demo's drivers answer it: Claude takes every
    /// entry as it is, and Codex stands in for an agent whose own allow-list matches only the
    /// first two words, so the editor's widened note has data (plan 01a2804e).
    pub(super) fn allowed_command_forms_now(
        &self,
        driver: &str,
        commands: Vec<String>,
    ) -> Vec<AllowedCommandGrant> {
        let caps = self
            .chat_capabilities_now()
            .into_iter()
            .find(|caps| caps.id == driver);
        commands
            .into_iter()
            .map(|command| {
                let (effective, refused) = match &caps {
                    Some(caps) if caps.allowed_commands => (demo_widened(driver, &command), None),
                    Some(caps) => (
                        None,
                        Some(format!(
                            "{} cannot allow this command on every run",
                            caps.name
                        )),
                    ),
                    None => (
                        None,
                        Some(format!("the automation's driver {driver:?} is unknown")),
                    ),
                };
                AllowedCommandGrant {
                    command,
                    effective,
                    refused,
                }
            })
            .collect()
    }

    pub(super) fn automation_preview_now(
        &self,
        spec: &AutomationSpec,
        timezone: &str,
    ) -> Fallible<AutomationPreview> {
        let now = UnixMillis::now().0;
        check_spec(spec, timezone, now)?;
        Ok(AutomationPreview {
            next_fires: fires(spec, now).into_iter().map(UnixMillis).collect(),
            description: if matches!(spec, AutomationSpec::Interval { .. }) {
                describe(spec)
            } else {
                describe_in_zone(spec, timezone)
            },
        })
    }

    pub(super) fn subscribe_automation_list_now(&self) -> AutomationListStream {
        let (tx, rx) = mpsc::unbounded_channel();
        self.state().automation.list_watchers.push(tx);
        rx
    }

    /// End the live streams (the daemon went unreachable).
    pub(super) fn drop_automation_watchers(&self) {
        self.state().automation.list_watchers.clear();
    }
}
