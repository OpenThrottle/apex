//! The demo daemon's scheduled runs (plan 9be2c046): a few seeded schedules with run history, the
//! `scheduling.*` methods of [`AppClient`](crate::client::AppClient), a list stream, and the same
//! kind of field errors the real daemon answers with.
//!
//! The fake does not know time zones: it counts fire times in UTC, which is enough to show the
//! editor's preview. The real answer is the daemon's (`ot-schedule`).

use std::cmp::Reverse;
use std::time::Duration;

use ot_client::domain::{
    ChatAccess, ChatId, ChatTurnId, Destination, IntervalUnit, MisfirePolicy, NewSchedule,
    Schedule, ScheduleDraft, ScheduleId, ScheduleRun, ScheduleRunId, ScheduleRunStatus,
    ScheduleRunTrigger, ScheduleSpec, UnixMillis, Weekday, Workspace, describe, describe_in_zone,
};
use ot_client::{
    Change, Cursor, FieldError, Page, ScheduleField, ScheduleListChanged, ScheduleListItem,
    SchedulePreview, ScheduleRunStarted, schedule_runs_limit,
};
use tokio::sync::mpsc;

use super::MemoryDaemon;
use crate::client::{ClientFailure, FailureKind, Fallible, ScheduleListStream};

const MIN: i64 = 60_000;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 86_400_000;

/// What the demo daemon holds of schedules.
#[derive(Debug, Default)]
pub(super) struct ScheduleState {
    schedules: Vec<Schedule>,
    runs: Vec<ScheduleRun>,
    next_event: i64,
    list_watchers: Vec<mpsc::UnboundedSender<ScheduleListChanged>>,
}

impl ScheduleState {
    fn item(&self, id: ScheduleId) -> Option<ScheduleListItem> {
        let schedule = self.schedules.iter().find(|s| s.id == id)?;
        let last_run = self
            .runs
            .iter()
            .filter(|r| r.schedule_id == id)
            .max_by_key(|r| (r.created_at, r.id))
            .cloned();
        Some(ScheduleListItem {
            description: describe_in_zone(&schedule.draft.spec, &schedule.draft.timezone),
            schedule: schedule.clone(),
            last_run,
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
    }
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
            workspace,
            spec,
            timezone: timezone.to_owned(),
            misfire: MisfirePolicy::RunOnce,
            timeout_minutes: 15,
        };
        let mut schedules = vec![
            (
                draft(
                    "Daily digest",
                    "Summarize yesterday's commits and open pull requests, and list anything that needs me.",
                    Workspace::NewWorktree {
                        repository_id: apex,
                        base_branch: None,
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
        ];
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
        state.schedule.runs = runs;
        // The chats the runs made carry the "Scheduled" marker.
        let first = state.schedule.schedules[0].id;
        let marked: Vec<ChatId> = state
            .schedule
            .runs
            .iter()
            .filter_map(|r| r.chat_id)
            .collect();
        state.chat.mark_scheduled(&marked, first);
    }

    /// Tell the list's followers about `id`, and the entity stream.
    fn schedule_changed(state: &mut super::State, id: ScheduleId) {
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
        let mut runs: Vec<ScheduleRun> = self
            .state()
            .schedule
            .runs
            .iter()
            .filter(|r| r.schedule_id == id)
            .cloned()
            .collect();
        runs.sort_by_key(|r| (Reverse(r.created_at), Reverse(r.id)));
        runs
    }

    /// The checks `scheduling.create` and `update` make, in the daemon's words.
    fn check_draft(&self, draft: &ScheduleDraft, now: i64) -> Result<(), ClientFailure> {
        if draft.name.trim().is_empty() {
            return Err(field(ScheduleField::Name, "give the schedule a name"));
        }
        if draft.prompt.trim().is_empty() {
            return Err(field(ScheduleField::Prompt, "write the prompt it runs"));
        }
        if !(1..=240).contains(&draft.timeout_minutes) {
            return Err(field(
                ScheduleField::Timeout,
                "the timeout is 1 to 240 minutes",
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
            chat,
            turn,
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
