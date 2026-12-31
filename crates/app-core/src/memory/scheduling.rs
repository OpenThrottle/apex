//! The demo daemon's scheduled runs (plan 9be2c046): a few seeded schedules with run history, the
//! `scheduling.*` methods of [`AppClient`](crate::client::AppClient), a list stream, and the same
//! kind of field errors the real daemon answers with.
//!
//! The fake does not know time zones: it counts fire times in UTC, which is enough to show the
//! editor's preview. The real answer is the daemon's (`ot-schedule`).

use std::cmp::Reverse;
use std::time::Duration;

use ot_client::domain::CheckoutId;
use ot_client::domain::{
    ApprovalState, ChatAccess, ChatId, ChatTurnId, CronFields, Destination, IntervalUnit,
    MisfirePolicy, NewSchedule, RuleKind, RuleSpec, Schedule, ScheduleCreatedVia, ScheduleDraft,
    ScheduleId, ScheduleRun, ScheduleRunId, ScheduleRunStatus, ScheduleRunTrigger, ScheduleSpec,
    UnixMillis, Weekday, Workspace, describe, describe_in_zone,
};
use ot_client::{
    AllowedCommandGrant, Change, Cursor, FieldError, KeptWorktree, Page, PrunedBranch,
    RemovedScheduledWorktree, SCHEDULE_RECENT_RUNS, ScheduleField, ScheduleGrantOffer,
    ScheduleGrantScope, ScheduleListChanged, ScheduleListItem, SchedulePreview, ScheduleRunStarted,
    ScheduledWorktree, ScheduledWorktreeSize, ScheduledWorktreeState, WorktreeRemoval,
    schedule_runs_limit,
};
use serde_json::Value;
use tokio::sync::mpsc;

use super::MemoryDaemon;
use crate::client::{ClientFailure, FailureKind, Fallible, ScheduleListStream};

const MIN: i64 = 60_000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 86_400_000;

/// What the demo daemon holds of schedules.
/// The most allowed commands a schedule holds, as the daemon's `MAX_ALLOWED_COMMANDS`.
const DEMO_MAX_ALLOWED: usize = 20;

/// The allowed-command entry a scope forms, as `ot_schedule::entry_for_rule` does for the cases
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

/// What "Allow on every run" offers on a request of `tool` with `input`, on `schedule`.
pub(super) fn demo_offer(schedule: &Schedule, tool: &str, input: &Value) -> ScheduleGrantOffer {
    let mut refused = None;
    let mut scopes = Vec::new();
    for rule in RuleSpec::scopes_for_request(tool, input, None) {
        match demo_entry(&rule) {
            None => {}
            Some(Ok(entry)) => scopes.push(ScheduleGrantScope {
                rule,
                entry,
                effective: None,
            }),
            Some(Err(reason)) => {
                refused.get_or_insert(reason);
            }
        }
    }
    ScheduleGrantOffer {
        schedule_id: schedule.id,
        schedule_name: schedule.draft.name.clone(),
        driver_name: "Claude Code".to_owned(),
        refused: scopes.is_empty().then(|| {
            refused.unwrap_or_else(|| {
                "no safe entry can be formed for this command; allow it once".to_owned()
            })
        }),
        scopes,
        full: schedule.draft.allowed_commands.len() >= DEMO_MAX_ALLOWED,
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
pub(super) struct ScheduleState {
    schedules: Vec<Schedule>,
    runs: Vec<ScheduleRun>,
    /// The per-run worktrees Settings lists, and their sizes in bytes.
    worktrees: Vec<(ScheduledWorktree, u64)>,
    next_event: i64,
    list_watchers: Vec<mpsc::UnboundedSender<ScheduleListChanged>>,
}

impl ScheduleState {
    /// The live schedule whose run started `turn` (plan 01a2804e): none for the user's own
    /// follow-up, or a turn no schedule started.
    pub(super) fn schedule_of_turn(&self, turn: ChatTurnId) -> Option<&Schedule> {
        let run = self.runs.iter().find(|r| r.turn_id == Some(turn))?;
        self.schedules
            .iter()
            .find(|s| s.id == run.schedule_id && s.deleted_at.is_none())
    }

    /// `scheduling.addAllowedCommand`, as the daemon does it: a listed entry adds nothing, a full
    /// list is refused.
    pub(super) fn add_allowed_command(&mut self, id: ScheduleId, entry: &str) -> Fallible<()> {
        let schedule = self
            .schedules
            .iter_mut()
            .find(|s| s.id == id && s.deleted_at.is_none())
            .ok_or_else(not_found)?;
        let list = &mut schedule.draft.allowed_commands;
        if list.iter().any(|e| e == entry) {
            return Ok(());
        }
        if list.len() >= DEMO_MAX_ALLOWED {
            return Err(ClientFailure::new(
                FailureKind::Conflict,
                format!(
                    "This schedule already allows {DEMO_MAX_ALLOWED} commands. Remove one in the schedule editor."
                ),
            ));
        }
        list.push(entry.to_owned());
        schedule.updated_at = UnixMillis::now();
        Ok(())
    }

    fn item(&self, id: ScheduleId) -> Option<ScheduleListItem> {
        let schedule = self.schedules.iter().find(|s| s.id == id)?;
        let last_run = self
            .runs
            .iter()
            .filter(|r| r.schedule_id == id)
            .max_by_key(|r| (r.created_at, r.id))
            .cloned();
        let mut runs: Vec<_> = self.runs.iter().filter(|r| r.schedule_id == id).collect();
        runs.sort_by_key(|r| (r.created_at, r.id));
        let keep = usize::try_from(SCHEDULE_RECENT_RUNS).unwrap_or(usize::MAX);
        let recent_runs = runs
            .iter()
            .skip(runs.len().saturating_sub(keep))
            .map(|r| r.status)
            .collect();
        Some(ScheduleListItem {
            description: describe_in_zone(&schedule.draft.spec, &schedule.draft.timezone),
            schedule: schedule.clone(),
            last_run,
            recent_runs,
            overtaken_runs: Vec::new(),
            questions: Vec::new(),
        })
    }
}

fn not_found() -> ClientFailure {
    ClientFailure::new(FailureKind::NotFound, "schedule not found")
}

fn field(field: ScheduleField, message: &str) -> ClientFailure {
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
/// [`days_of`], so the demo's once schedule is always two days out.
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
fn fires(spec: &ScheduleSpec, now: i64) -> Vec<i64> {
    match spec {
        ScheduleSpec::Webhook => Vec::new(),
        ScheduleSpec::AtTime { time, weekdays } => {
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
        ScheduleSpec::Once { at } => {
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
        ScheduleSpec::Interval { every, unit } => {
            let step = i64::from(*every) * unit.millis();
            (1..=5).map(|k| now + k * step).collect()
        }
        ScheduleSpec::Cron { expression } => {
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
fn check_spec(spec: &ScheduleSpec, timezone: &str, now: i64) -> Result<(), ClientFailure> {
    if timezone != "UTC" && !timezone.contains('/') {
        return Err(field(
            ScheduleField::Timezone,
            &format!("{timezone:?} is not an IANA time zone, such as Europe/London"),
        ));
    }
    match spec {
        ScheduleSpec::AtTime { time, weekdays } => {
            if minutes_of(time).is_none() {
                return Err(field(ScheduleField::Spec, "the time must be HH:MM"));
            }
            if weekdays.is_empty() {
                return Err(field(ScheduleField::Spec, "pick at least one weekday"));
            }
        }
        ScheduleSpec::Once { .. } => {
            if fires(spec, now).is_empty() {
                return Err(field(ScheduleField::Spec, "that time is in the past"));
            }
        }
        ScheduleSpec::Interval { every, unit } => {
            let minutes = i64::from(*every) * unit.millis() / MIN;
            if minutes < 5 {
                return Err(field(
                    ScheduleField::Spec,
                    "an interval is at least 5 minutes",
                ));
            }
            if minutes > 7 * 24 * 60 {
                return Err(field(ScheduleField::Spec, "an interval is at most 7 days"));
            }
        }
        ScheduleSpec::Cron { expression } => {
            CronFields::parse(expression)
                .map_err(|err| field(ScheduleField::Spec, &err.to_string()))?;
            if fires(spec, now).is_empty() {
                return Err(field(
                    ScheduleField::Spec,
                    "that cron expression never fires",
                ));
            }
        }
        ScheduleSpec::Webhook => {}
    }
    Ok(())
}

impl MemoryDaemon {
    pub(super) fn seed_schedules(&self) {
        let now = UnixMillis::now().0;
        let apex = ot_client::domain::RepositoryId::from(super::id(5_001));
        let mut state = self.state();
        // The demo's checkouts (the chat composer's) are the ones a schedule can use.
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
                     spec: ScheduleSpec,
                     timezone: &str| ScheduleDraft {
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
        };
        let mut schedules = vec![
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
                    ScheduleSpec::AtTime {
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
                    ScheduleSpec::Interval {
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
                    ScheduleSpec::Once {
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
                    ScheduleSpec::Interval {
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
                    ScheduleSpec::AtTime {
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
        if let Some((check, ..)) = schedules.get_mut(1) {
            check.driver = "antigravity".to_owned();
            check.model = Some("gemini-3-pro".to_owned());
            check.allowed_commands = vec![
                "cargo deny check *".to_owned(),
                "cargo outdated --workspace".to_owned(),
            ];
        }
        let scheduled_chats: Vec<(ChatId, ChatTurnId)> = state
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
        for (n, (draft, enabled, imported_cron)) in schedules.drain(..).enumerate() {
            let created = now - (10 - n as i64) * DAY;
            let id = ScheduleId::from(super::id(6_000 + n as u128));
            let agent_made = n == 4;
            let next = enabled
                .then(|| fires(&draft.spec, now).first().copied())
                .flatten();
            state.schedule.schedules.push(Schedule {
                id,
                draft,
                chat_id: None,
                anchor_at: UnixMillis(created),
                enabled,
                next_fire_at: next.map(UnixMillis),
                last_fired_at: None,
                imported_cron,
                created_via: if agent_made {
                    ScheduleCreatedVia::Mcp
                } else {
                    ScheduleCreatedVia::App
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
                           status: ScheduleRunStatus,
                           trigger: ScheduleRunTrigger,
                           chat: Option<(ChatId, ChatTurnId)>,
                           outcome: Option<&str>| {
                    let at = now - k * DAY - 15 * HOUR;
                    ScheduleRun {
                        id: ScheduleRunId::from(super::id(6_100 + k as u128)),
                        schedule_id: id,
                        trigger,
                        status,
                        chat_id: chat.map(|c| c.0),
                        turn_id: chat.map(|c| c.1),
                        checkout_id: None,
                        checkout_path: chat.map(|_| {
                            "/Users/demo/.openthrottle/worktrees/apex/schedule/daily-digest"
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
                    }
                };
                runs.push(run(
                    1,
                    ScheduleRunStatus::Completed,
                    ScheduleRunTrigger::Schedule,
                    scheduled_chats.first().copied(),
                    None,
                ));
                runs.push(run(
                    2,
                    ScheduleRunStatus::Failed,
                    ScheduleRunTrigger::Schedule,
                    scheduled_chats.get(1).copied(),
                    Some("the agent exited with an error"),
                ));
                runs.push(run(
                    3,
                    ScheduleRunStatus::Skipped,
                    ScheduleRunTrigger::CatchUp,
                    None,
                    Some("missed while the Mac slept or otd was off"),
                ));
                runs.push(run(
                    4,
                    ScheduleRunStatus::Completed,
                    ScheduleRunTrigger::RunNow,
                    scheduled_chats.get(2).copied(),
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
        if let (Some((chat_id, turn_id, at)), Some(schedule)) =
            (waiting, state.schedule.schedules.get(2))
        {
            runs.push(ScheduleRun {
                id: ScheduleRunId::from(super::id(6_150)),
                schedule_id: schedule.id,
                trigger: ScheduleRunTrigger::RunNow,
                status: ScheduleRunStatus::Running,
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
            });
            let release = schedule.id;
            state.chat.mark_scheduled(&[chat_id], release);
        }
        // Four worktrees of the first schedule: two clean, one with changes, one with unpushed
        // commits.
        let first_schedule = state.schedule.schedules[0].id;
        let apex_name = "apex".to_owned();
        let worktrees: Vec<(ScheduledWorktree, u64)> = runs
            .iter()
            .filter(|r| r.checkout_path.is_some())
            .enumerate()
            .map(|(k, run)| {
                let (state, dirty, unpushed) = match k {
                    1 => (ScheduledWorktreeState::Dirty, true, false),
                    2 => (ScheduledWorktreeState::Unpushed, false, true),
                    _ => (ScheduledWorktreeState::Clean, false, false),
                };
                let checkout_id = CheckoutId::from(super::id(6_200 + k as u128));
                (
                    ScheduledWorktree {
                        checkout_id,
                        path: format!(
                            "/Users/demo/.openthrottle/worktrees/apex/schedule/daily-digest-{k}"
                        ),
                        branch: Some(format!("schedule/daily-digest/2026120{}-0900", k + 1)),
                        repository_id: apex,
                        repository_name: apex_name.clone(),
                        schedule_id: first_schedule,
                        schedule_name: Some("Daily digest".to_owned()),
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
        state.schedule.worktrees = worktrees;
        state.schedule.runs = runs;
        // The chats the runs made carry the "Scheduled" marker.
        let first = state.schedule.schedules[0].id;
        let marked: Vec<ChatId> = state
            .schedule
            .runs
            .iter()
            .filter(|r| r.schedule_id == first)
            .filter_map(|r| r.chat_id)
            .collect();
        state.chat.mark_scheduled(&marked, first);
    }

    /// Tell the list's followers about `id`, and the entity stream.
    pub(super) fn schedule_changed(state: &mut super::State, id: ScheduleId) {
        if let Some(item) = state.schedule.item(id) {
            state.schedule.next_event += 1;
            let change = ScheduleListChanged {
                event_id: state.schedule.next_event,
                item,
            };
            state
                .schedule
                .list_watchers
                .retain(|w| w.send(change.clone()).is_ok());
        }
        Self::publish(state, Change::ScheduleChanged(id));
    }

    pub(super) fn scheduled_worktrees_now(&self) -> Vec<ScheduledWorktree> {
        let mut rows: Vec<ScheduledWorktree> = self
            .state()
            .schedule
            .worktrees
            .iter()
            .map(|(row, _)| row.clone())
            .collect();
        rows.sort_by_key(|row| Reverse(row.run_at));
        rows
    }

    pub(super) fn scheduled_worktree_sizes_now(
        &self,
        ids: &[CheckoutId],
    ) -> Vec<ScheduledWorktreeSize> {
        let state = self.state();
        ids.iter()
            .filter_map(|id| {
                let (_, bytes) = state
                    .schedule
                    .worktrees
                    .iter()
                    .find(|(row, _)| row.checkout_id == *id)?;
                Some(ScheduledWorktreeSize {
                    checkout_id: *id,
                    bytes: Some(*bytes),
                    capped: false,
                })
            })
            .collect()
    }

    /// Remove worktrees as the daemon does: one that needs a confirm stays unless `force`.
    pub(super) fn remove_scheduled_worktrees_now(
        &self,
        ids: &[CheckoutId],
        force: bool,
    ) -> WorktreeRemoval {
        let mut state = self.state();
        let mut report = WorktreeRemoval::default();
        for id in ids {
            let Some(at) = state
                .schedule
                .worktrees
                .iter()
                .position(|(row, _)| row.checkout_id == *id)
            else {
                continue;
            };
            let row = state.schedule.worktrees[at].0.clone();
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
            state.schedule.worktrees.remove(at);
            report.removed.push(RemovedScheduledWorktree {
                checkout_id: row.checkout_id,
                path: row.path,
                branch_deleted: !row.unpushed,
                branch: row.branch,
            });
        }
        report
    }

    /// Every clean one, or only `schedule`'s.
    pub(super) fn remove_clean_scheduled_worktrees_now(
        &self,
        schedule: Option<ScheduleId>,
    ) -> WorktreeRemoval {
        let clean: Vec<CheckoutId> = self
            .state()
            .schedule
            .worktrees
            .iter()
            .filter(|(row, _)| {
                !row.in_use
                    && !row.state.needs_confirm()
                    && schedule.is_none_or(|id| row.schedule_id == id)
            })
            .map(|(row, _)| row.checkout_id)
            .collect();
        self.remove_scheduled_worktrees_now(&clean, false)
    }

    pub(super) fn prune_schedule_branches_now(&self) -> Vec<PrunedBranch> {
        Vec::new()
    }

    pub(super) fn schedules_now(&self) -> Vec<ScheduleListItem> {
        let state = self.state();
        let mut ids: Vec<(Reverse<i64>, Reverse<ScheduleId>)> = state
            .schedule
            .schedules
            .iter()
            .filter(|s| s.deleted_at.is_none())
            .map(|s| (Reverse(s.created_at.0), Reverse(s.id)))
            .collect();
        ids.sort();
        ids.into_iter()
            .filter_map(|(_, Reverse(id))| state.schedule.item(id))
            .collect()
    }

    pub(super) fn schedule_get_now(&self, id: ScheduleId) -> Option<ScheduleListItem> {
        self.state().schedule.item(id)
    }

    /// The schedule as the daemon has it (for tests).
    #[must_use]
    pub fn schedule_now(&self, id: ScheduleId) -> Option<ScheduleListItem> {
        self.schedule_get_now(id)
    }

    /// Every schedule's id, newest first (for tests).
    #[must_use]
    pub fn schedule_ids(&self) -> Vec<ScheduleId> {
        self.schedules_now().iter().map(|i| i.schedule.id).collect()
    }

    /// The schedules (not deleted) with this name, for tests.
    #[must_use]
    pub fn schedules_named(&self, name: &str) -> Vec<ScheduleListItem> {
        self.schedules_now()
            .into_iter()
            .filter(|i| i.schedule.draft.name == name)
            .collect()
    }

    /// Every run of a schedule, newest first (for tests).
    #[must_use]
    pub fn schedule_runs_now(&self, id: ScheduleId) -> Vec<ScheduleRun> {
        let state = self.state();
        let mut runs: Vec<ScheduleRun> = state
            .schedule
            .runs
            .iter()
            .filter(|r| r.schedule_id == id)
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

    /// The checks `scheduling.create` and `update` make, in the daemon's words.
    fn check_draft(&self, draft: &ScheduleDraft, now: i64) -> Result<(), ClientFailure> {
        if draft.name.trim().is_empty() {
            return Err(field(ScheduleField::Name, "give the schedule a name"));
        }
        let longest = match draft.command() {
            Some(command) if command.trim().is_empty() => {
                return Err(field(ScheduleField::Command, "write the command it runs"));
            }
            Some(_) => 1440,
            None if draft.prompt.trim().is_empty() => {
                return Err(field(ScheduleField::Prompt, "write the prompt it runs"));
            }
            None => 240,
        };
        if !(1..=longest).contains(&draft.timeout_minutes) {
            return Err(field(
                ScheduleField::Timeout,
                &format!("the timeout is 1 to {longest} minutes"),
            ));
        }
        check_spec(&draft.spec, &draft.timezone, now)?;
        let state = self.state();
        let repository = draft.workspace.repository_id();
        if !state.repositories.iter().any(|r| r.id == repository) {
            return Err(field(
                ScheduleField::Workspace,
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
                        ScheduleField::Workspace,
                        "that checkout is not one of the repository's",
                    ));
                }
                if draft.access == ChatAccess::FullAccess {
                    return Err(field(
                        ScheduleField::Access,
                        "full access needs a new worktree per run",
                    ));
                }
            }
            Workspace::NewWorktree { base_branch, .. } => {
                if draft.destination == Destination::Chat {
                    return Err(field(
                        ScheduleField::Workspace,
                        "a schedule that continues one chat needs an existing checkout",
                    ));
                }
                if let Some(branch) = base_branch
                    && branch == "missing"
                {
                    return Err(field(
                        ScheduleField::BaseBranch,
                        &format!("no branch named {branch}"),
                    ));
                }
            }
        }
        Ok(())
    }

    pub(super) fn schedule_create_now(&self, new: NewSchedule) -> Fallible<ScheduleListItem> {
        let now = UnixMillis::now().0;
        self.check_draft(&new.draft, now)?;
        let id = new.id.unwrap_or_else(ScheduleId::new_v7);
        let mut state = self.state();
        let next = new
            .enabled
            .then(|| fires(&new.draft.spec, now).first().copied())
            .flatten();
        state.schedule.schedules.push(Schedule {
            id,
            draft: new.draft,
            chat_id: None,
            anchor_at: UnixMillis(now),
            enabled: new.enabled,
            next_fire_at: next.map(UnixMillis),
            last_fired_at: None,
            imported_cron: new.imported_cron,
            created_via: ScheduleCreatedVia::App,
            approval_state: ApprovalState::Approved,
            deleted_at: None,
            created_at: UnixMillis(now),
            updated_at: UnixMillis(now),
        });
        Self::schedule_changed(&mut state, id);
        state.schedule.item(id).ok_or_else(not_found)
    }

    pub(super) fn schedule_update_now(
        &self,
        id: ScheduleId,
        draft: ScheduleDraft,
    ) -> Fallible<ScheduleListItem> {
        let now = UnixMillis::now().0;
        self.check_draft(&draft, now)?;
        let mut state = self.state();
        let schedule = state
            .schedule
            .schedules
            .iter_mut()
            .find(|s| s.id == id && s.deleted_at.is_none())
            .ok_or_else(not_found)?;
        schedule.next_fire_at = schedule
            .enabled
            .then(|| fires(&draft.spec, now).first().copied().map(UnixMillis))
            .flatten();
        schedule.draft = draft;
        schedule.anchor_at = UnixMillis(now);
        schedule.updated_at = UnixMillis(now);
        Self::schedule_changed(&mut state, id);
        state.schedule.item(id).ok_or_else(not_found)
    }

    pub(super) fn schedule_set_enabled_now(
        &self,
        id: ScheduleId,
        enabled: bool,
    ) -> Fallible<ScheduleListItem> {
        let now = UnixMillis::now().0;
        let mut state = self.state();
        let schedule = state
            .schedule
            .schedules
            .iter_mut()
            .find(|s| s.id == id && s.deleted_at.is_none())
            .ok_or_else(not_found)?;
        if enabled && schedule.approval_state == ApprovalState::Pending {
            return Err(field(
                ScheduleField::Spec,
                "approve this schedule to switch it on: an agent made it",
            ));
        }
        if enabled && schedule.imported_cron.is_some() {
            return Err(field(
                ScheduleField::Spec,
                "set a new timing first: this one was imported from a cron the app cannot read",
            ));
        }
        schedule.enabled = enabled;
        schedule.next_fire_at = enabled
            .then(|| {
                fires(&schedule.draft.spec, now)
                    .first()
                    .copied()
                    .map(UnixMillis)
            })
            .flatten();
        schedule.updated_at = UnixMillis(now);
        Self::schedule_changed(&mut state, id);
        state.schedule.item(id).ok_or_else(not_found)
    }

    /// The user accepts a schedule an agent made: it is enabled and gets its next fire.
    pub(super) fn schedule_approve_now(&self, id: ScheduleId) -> Fallible<ScheduleListItem> {
        let now = UnixMillis::now().0;
        let mut state = self.state();
        let schedule = state
            .schedule
            .schedules
            .iter_mut()
            .find(|s| s.id == id && s.deleted_at.is_none())
            .ok_or_else(not_found)?;
        schedule.approval_state = ApprovalState::Approved;
        schedule.enabled = true;
        schedule.anchor_at = UnixMillis(now);
        schedule.next_fire_at = fires(&schedule.draft.spec, now)
            .first()
            .copied()
            .map(UnixMillis);
        schedule.updated_at = UnixMillis(now);
        Self::schedule_changed(&mut state, id);
        state.schedule.item(id).ok_or_else(not_found)
    }

    pub(super) fn schedule_duplicate_now(&self, id: ScheduleId) -> Fallible<ScheduleListItem> {
        let now = UnixMillis::now().0;
        let mut state = self.state();
        let original = state
            .schedule
            .schedules
            .iter()
            .find(|s| s.id == id && s.deleted_at.is_none())
            .cloned()
            .ok_or_else(not_found)?;
        let copy_id = ScheduleId::new_v7();
        let mut draft = original.draft;
        draft.name = format!("{} (copy)", draft.name);
        state.schedule.schedules.push(Schedule {
            id: copy_id,
            draft,
            chat_id: None,
            anchor_at: UnixMillis(now),
            enabled: false,
            next_fire_at: None,
            last_fired_at: None,
            imported_cron: original.imported_cron,
            created_via: ScheduleCreatedVia::App,
            approval_state: ApprovalState::Approved,
            deleted_at: None,
            created_at: UnixMillis(now),
            updated_at: UnixMillis(now),
        });
        Self::schedule_changed(&mut state, copy_id);
        state.schedule.item(copy_id).ok_or_else(not_found)
    }

    pub(super) fn schedule_delete_now(&self, id: ScheduleId) -> Fallible<ScheduleListItem> {
        let now = UnixMillis::now();
        let mut state = self.state();
        let schedule = state
            .schedule
            .schedules
            .iter_mut()
            .find(|s| s.id == id && s.deleted_at.is_none())
            .ok_or_else(not_found)?;
        schedule.deleted_at = Some(now);
        schedule.enabled = false;
        schedule.next_fire_at = None;
        Self::schedule_changed(&mut state, id);
        state.schedule.item(id).ok_or_else(not_found)
    }

    pub(super) fn schedule_run_now_now(&self, id: ScheduleId) -> Fallible<ScheduleRunStarted> {
        let now = UnixMillis::now();
        let run_id = ScheduleRunId::new_v7();
        let (chat, turn) = {
            let mut state = self.state();
            let schedule = state
                .schedule
                .schedules
                .iter()
                .find(|s| s.id == id && s.deleted_at.is_none())
                .cloned()
                .ok_or_else(not_found)?;
            let (chat, turn) =
                state
                    .chat
                    .scheduled_turn(&schedule.draft.name, &schedule.draft.prompt, id, now);
            state.schedule.runs.push(ScheduleRun {
                id: run_id,
                schedule_id: id,
                trigger: ScheduleRunTrigger::RunNow,
                status: ScheduleRunStatus::Running,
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
            });
            Self::schedule_changed(&mut state, id);
            Self::publish(&mut state, Change::ScheduleRunChanged(id));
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
            if let Some(run) = state.schedule.runs.iter_mut().find(|r| r.id == run_id) {
                run.status = ScheduleRunStatus::Completed;
                run.finished_at = Some(finished);
            }
            Self::schedule_changed(&mut state, id);
            Self::publish(&mut state, Change::ScheduleRunChanged(id));
        });
        let run = self
            .state()
            .schedule
            .runs
            .iter()
            .find(|r| r.id == run_id)
            .cloned()
            .ok_or_else(not_found)?;
        Ok(ScheduleRunStarted {
            run,
            chat: Some(chat),
            turn: Some(turn),
            queued: false,
        })
    }

    pub(super) fn schedule_runs_page(
        &self,
        id: ScheduleId,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> Fallible<Page<ScheduleRun>> {
        let after = after
            .map(|cursor| cursor.decode::<ScheduleRunId>())
            .transpose()
            .map_err(|err| ClientFailure::new(FailureKind::Other, err.to_string()))?;
        let limit = schedule_runs_limit(limit) as usize;
        let mut runs = self.schedule_runs_now(id);
        if let Some((at, after_id)) = after {
            runs.retain(|r| {
                (Reverse(r.created_at), Reverse(r.id)) > (Reverse(at), Reverse(after_id))
            });
        }
        let next = (runs.len() > limit)
            .then(|| &runs[limit - 1])
            .map(|r| Cursor::new(r.created_at, r.id));
        runs.truncate(limit);
        Ok(Page { items: runs, next })
    }

    /// `scheduling.allowedCommandForms`, as the demo's drivers answer it: Claude takes every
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
                        Some(format!("the schedule's driver {driver:?} is unknown")),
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

    pub(super) fn schedule_preview_now(
        &self,
        spec: &ScheduleSpec,
        timezone: &str,
    ) -> Fallible<SchedulePreview> {
        let now = UnixMillis::now().0;
        check_spec(spec, timezone, now)?;
        Ok(SchedulePreview {
            next_fires: fires(spec, now).into_iter().map(UnixMillis).collect(),
            description: if matches!(spec, ScheduleSpec::Interval { .. }) {
                describe(spec)
            } else {
                describe_in_zone(spec, timezone)
            },
        })
    }

    pub(super) fn subscribe_schedule_list_now(&self) -> ScheduleListStream {
        let (tx, rx) = mpsc::unbounded_channel();
        self.state().schedule.list_watchers.push(tx);
        rx
    }

    /// End the live streams (the daemon went unreachable).
    pub(super) fn drop_schedule_watchers(&self) {
        self.state().schedule.list_watchers.clear();
    }
}
