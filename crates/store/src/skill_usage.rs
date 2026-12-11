//! The `skill_calls` and `skill_outcomes` tables (plan 01a25698): skill calls and the outcomes
//! skills report, read from the agent CLIs' transcripts, and the per-skill counts and
//! calls the `usage.skill*` methods return.
//!
//! An outcome is tied to the latest call of its skill in its session made at or before it. Both
//! tables keep every row they are given once, and a call's outcome is recomputed for each
//! (agent, session, skill) a write touches, so reading lines in any order, or twice, ends the same.

use std::cmp::Reverse;
use std::collections::BTreeSet;

use ot_api::domain::{
    RunStatus, SkillAgentUsage, SkillCallChat, SkillCallEntry, SkillCallRepository, SkillCallRun,
    SkillEvent, SkillOutcome, SkillOutcomeCounts, SkillPathCounts, SkillRepositoryUsage,
    SkillUsageFilter, SkillUsageRepository, SkillUsageStats, SkillUsageWindow, UnixMillis,
};
use sqlx::SqliteConnection;

use crate::{Store, StoreError};

/// What one write of skill events stored that was not stored before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkillEventsAdded {
    pub calls: u64,
    pub outcomes: u64,
}

/// Set each call of one (agent, session, skill) to the latest outcome reported at or after it and
/// before the next call of the skill; `NULL` when there is none.
async fn resolve(
    conn: &mut SqliteConnection,
    agent: &str,
    session_id: &str,
    skill: &str,
) -> Result<(), StoreError> {
    sqlx::query!(
        "UPDATE skill_calls
         SET (outcome, outcome_at) = (
             SELECT o.outcome, o.at FROM skill_outcomes o
             WHERE o.agent = skill_calls.agent AND o.session_id = skill_calls.session_id
               AND o.skill = skill_calls.skill AND o.at >= skill_calls.called_at
               AND NOT EXISTS (
                   SELECT 1 FROM skill_calls n
                   WHERE n.agent = skill_calls.agent AND n.session_id = skill_calls.session_id
                     AND n.skill = skill_calls.skill AND n.called_at <= o.at
                     AND (n.called_at > skill_calls.called_at
                          OR (n.called_at = skill_calls.called_at AND n.id > skill_calls.id)))
             ORDER BY o.at DESC, o.id DESC LIMIT 1)
         WHERE agent = ?1 AND session_id = ?2 AND skill = ?3",
        agent,
        session_id,
        skill,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

fn count(value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(StoreError::corrupt)
}

/// Per skill (or for `skill` alone), the calls in `window` that `filter` keeps: how they ended, how they were
/// made and which agent made them. Most called first, then by name; a skill's agents likewise.
async fn usage_in(
    conn: &mut SqliteConnection,
    window: &SkillUsageWindow,
    filter: &SkillUsageFilter,
    skill: Option<&str>,
) -> Result<Vec<SkillUsageStats>, StoreError> {
    let (repository, path) = filter_text(filter);
    let rows = sqlx::query!(
        r#"SELECT skill AS "skill!: String", agent AS "agent!: String",
                  COUNT(*) AS "calls!: i64",
                  COALESCE(SUM(outcome = 'success'), 0) AS "success!: i64",
                  COALESCE(SUM(outcome = 'error'), 0) AS "error!: i64",
                  COALESCE(SUM(outcome = 'abandoned'), 0) AS "abandoned!: i64",
                  COALESCE(SUM(outcome IS NULL), 0) AS "none!: i64",
                  COALESCE(SUM(call_path = 'tool'), 0) AS "tool!: i64",
                  COALESCE(SUM(call_path = 'command'), 0) AS "command!: i64",
                  COALESCE(SUM(call_path = 'subagent'), 0) AS "subagent!: i64",
                  COUNT(DISTINCT session_id) AS "sessions!: i64",
                  MAX(called_at) AS "last!: i64"
           FROM skill_calls
           WHERE called_at >= ?1 AND called_at < ?2 AND (?3 IS NULL OR agent = ?3)
             AND (?4 IS NULL OR skill = ?4)
             AND (?5 IS NULL OR remote = (SELECT remote_url FROM repositories WHERE id = ?5))
             AND (?6 IS NULL OR call_path = ?6)
           GROUP BY skill, agent
           ORDER BY skill, COUNT(*) DESC, agent"#,
        window.start.0,
        window.end.0,
        window.agent,
        skill,
        repository,
        path,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut skills: Vec<SkillUsageStats> = Vec::new();
    // A skill's rows are adjacent, one per agent.
    for row in rows {
        if skills.last().is_none_or(|last| last.skill != row.skill) {
            skills.push(SkillUsageStats {
                skill: row.skill,
                calls: 0,
                outcomes: SkillOutcomeCounts::default(),
                paths: SkillPathCounts::default(),
                sessions: 0,
                last_called_at: UnixMillis(row.last),
                agents: Vec::new(),
            });
        }
        let Some(stats) = skills.last_mut() else {
            continue;
        };
        let calls = count(row.calls)?;
        let outcomes = SkillOutcomeCounts {
            success: count(row.success)?,
            error: count(row.error)?,
            abandoned: count(row.abandoned)?,
            none: count(row.none)?,
        };
        stats.calls += calls;
        stats.outcomes += outcomes;
        stats.paths.tool += count(row.tool)?;
        stats.paths.command += count(row.command)?;
        stats.paths.subagent += count(row.subagent)?;
        stats.sessions += count(row.sessions)?;
        stats.last_called_at = stats.last_called_at.max(UnixMillis(row.last));
        stats.agents.push(SkillAgentUsage {
            agent: row.agent,
            calls,
            outcomes,
        });
    }
    // Stable, so equal counts stay in the query's name order.
    skills.sort_by_key(|stats| Reverse(stats.calls));
    Ok(skills)
}

/// `filter` as the queries take it: the repository's id and the stored path.
fn filter_text(filter: &SkillUsageFilter) -> (Option<String>, Option<&'static str>) {
    (
        filter.repository.map(|id| id.to_string()),
        filter.path.map(|path| path.as_str()),
    )
}

/// A skill's calls in the window of equal length just before `window`, or `None` when the stored
/// calls do not cover it. A scan cannot read transcripts the CLIs already deleted, so it is
/// covered once any skill's call (by the window's agent) at or before its start is stored.
async fn previous_calls(
    conn: &mut SqliteConnection,
    skill: &str,
    window: &SkillUsageWindow,
) -> Result<Option<u64>, StoreError> {
    let length = window.end.0.saturating_sub(window.start.0);
    let start = window.start.0.saturating_sub(length);
    let row = sqlx::query!(
        r#"SELECT EXISTS (
                      SELECT 1 FROM skill_calls
                      WHERE called_at <= ?1 AND (?3 IS NULL OR agent = ?3)
                  ) AS "covered!: bool",
                  (SELECT COUNT(*) FROM skill_calls
                   WHERE skill = ?4 AND called_at >= ?1 AND called_at < ?2
                     AND (?3 IS NULL OR agent = ?3)) AS "calls!: i64""#,
        start,
        window.start.0,
        window.agent,
        skill,
    )
    .fetch_one(&mut *conn)
    .await?;
    row.covered.then(|| count(row.calls)).transpose()
}

/// A skill's calls in `window` per registered repository, most first, then by name; those
/// outside one last. A call's repository is the one [`Store::page_skill_calls`] gives it.
async fn per_repository(
    conn: &mut SqliteConnection,
    skill: &str,
    window: &SkillUsageWindow,
) -> Result<Vec<SkillRepositoryUsage>, StoreError> {
    let rows = sqlx::query!(
        r#"SELECT r.id AS "id?: String", r.name AS "name?: String",
                  COUNT(*) AS "calls!: i64",
                  COALESCE(SUM(c.outcome = 'success'), 0) AS "success!: i64",
                  COALESCE(SUM(c.outcome = 'error'), 0) AS "error!: i64",
                  COALESCE(SUM(c.outcome = 'abandoned'), 0) AS "abandoned!: i64",
                  COALESCE(SUM(c.outcome IS NULL), 0) AS "none!: i64"
           FROM skill_calls c
           LEFT JOIN repositories r ON r.remote_url = c.remote
           WHERE c.skill = ?1 AND c.called_at >= ?2 AND c.called_at < ?3
             AND (?4 IS NULL OR c.agent = ?4)
           GROUP BY r.id
           ORDER BY r.id IS NULL, COUNT(*) DESC, r.name, r.id"#,
        skill,
        window.start.0,
        window.end.0,
        window.agent,
    )
    .fetch_all(&mut *conn)
    .await?;
    rows.into_iter()
        .map(|row| {
            let repository = row
                .id
                .zip(row.name)
                .map(|(id, name)| {
                    Ok::<_, StoreError>(SkillUsageRepository {
                        id: id.parse().map_err(StoreError::corrupt)?,
                        name,
                    })
                })
                .transpose()?;
            Ok(SkillRepositoryUsage {
                repository,
                calls: count(row.calls)?,
                outcomes: SkillOutcomeCounts {
                    success: count(row.success)?,
                    error: count(row.error)?,
                    abandoned: count(row.abandoned)?,
                    none: count(row.none)?,
                },
            })
        })
        .collect()
}

/// What to say of a call its plan run ended on: that it was stopped, or the first line of why it
/// failed.
fn run_note(status: RunStatus, reason: Option<&str>) -> Option<String> {
    match status {
        RunStatus::Cancelled => Some("Run stopped".to_owned()),
        RunStatus::Failed | RunStatus::Stale => reason
            .and_then(|reason| reason.lines().map(str::trim).find(|line| !line.is_empty()))
            .map(|line| format!("Run failed: {line}")),
        RunStatus::Queued | RunStatus::InProgress | RunStatus::Completed => None,
    }
}

/// One skill's calls over a window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillUsageOf {
    /// `None` when there are no calls.
    pub stats: Option<SkillUsageStats>,
    /// The outcomes in each bucket asked for.
    pub buckets: Vec<SkillOutcomeCounts>,
    /// The calls in the window of equal length just before, when the stored calls cover it.
    pub previous_calls: Option<u64>,
    /// The calls per registered repository; those outside one last.
    pub repositories: Vec<SkillRepositoryUsage>,
}

/// The sort key of a [`SkillCallsPage`]'s last call: when it was made, and its id.
pub type SkillCallPageKey = (UnixMillis, i64);

/// One page of a skill's calls, and the key of the page after it (`None` on the last page).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillCallsPage {
    pub items: Vec<SkillCallEntry>,
    pub next: Option<SkillCallPageKey>,
}

impl Store {
    /// Store skill calls and outcomes, skipping any already stored, and tie the new outcomes to
    /// their calls, in one transaction.
    pub async fn record_skill_events(
        &self,
        events: &[SkillEvent],
    ) -> Result<SkillEventsAdded, StoreError> {
        let mut added = SkillEventsAdded::default();
        if events.is_empty() {
            return Ok(added);
        }
        let mut touched: BTreeSet<(&str, &str, &str)> = BTreeSet::new();
        let mut tx = self.begin().await?;
        for event in events {
            match event {
                SkillEvent::Call(call) => {
                    let path = call.path.as_str();
                    let done = sqlx::query!(
                        "INSERT INTO skill_calls (agent, call_key, session_id, skill, call_path,
                             remote, branch, called_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                         ON CONFLICT (agent, call_key) DO NOTHING",
                        call.agent,
                        call.call_key,
                        call.session_id,
                        call.skill,
                        path,
                        call.remote,
                        call.branch,
                        call.called_at.0,
                    )
                    .execute(&mut *tx)
                    .await?;
                    if done.rows_affected() > 0 {
                        added.calls += 1;
                        touched.insert((&call.agent, &call.session_id, &call.skill));
                    }
                }
                SkillEvent::Outcome(report) => {
                    let outcome = report.outcome.as_str();
                    let done = sqlx::query!(
                        "INSERT INTO skill_outcomes (agent, outcome_key, session_id, skill,
                             outcome, at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                         ON CONFLICT (agent, outcome_key) DO NOTHING",
                        report.agent,
                        report.outcome_key,
                        report.session_id,
                        report.skill,
                        outcome,
                        report.at.0,
                    )
                    .execute(&mut *tx)
                    .await?;
                    if done.rows_affected() > 0 {
                        added.outcomes += 1;
                        touched.insert((&report.agent, &report.session_id, &report.skill));
                    }
                }
            }
        }
        for (agent, session_id, skill) in touched {
            resolve(&mut tx, agent, session_id, skill).await?;
        }
        tx.commit().await?;
        Ok(added)
    }

    /// Per skill, the calls in `window` that `filter` keeps: how they ended, how they were made
    /// and which agent made them. Most called first, then by name; a skill's agents likewise.
    /// With them, how many distinct sessions made those calls.
    pub async fn skill_usage(
        &self,
        window: &SkillUsageWindow,
        filter: &SkillUsageFilter,
    ) -> Result<(Vec<SkillUsageStats>, u64), StoreError> {
        let (repository, path) = filter_text(filter);
        let mut tx = self.pool.begin().await?;
        let skills = usage_in(&mut tx, window, filter, None).await?;
        let sessions = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "sessions!: i64" FROM (
                   SELECT DISTINCT agent, session_id FROM skill_calls
                   WHERE called_at >= ?1 AND called_at < ?2 AND (?3 IS NULL OR agent = ?3)
                     AND (?4 IS NULL
                          OR remote = (SELECT remote_url FROM repositories WHERE id = ?4))
                     AND (?5 IS NULL OR call_path = ?5))"#,
            window.start.0,
            window.end.0,
            window.agent,
            repository,
            path,
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok((skills, count(sessions)?))
    }

    /// One skill's calls in `window`, their outcomes in each bucket between consecutive `edges` and
    /// in each repository, and the calls of the window before. Read together, so the buckets add up to the totals when
    /// the edges run from the window's start to its end.
    pub async fn skill_usage_of(
        &self,
        skill: &str,
        window: &SkillUsageWindow,
        edges: &[UnixMillis],
    ) -> Result<SkillUsageOf, StoreError> {
        let pairs: Vec<[i64; 2]> = edges.windows(2).map(|e| [e[0].0, e[1].0]).collect();
        let mut buckets = vec![SkillOutcomeCounts::default(); pairs.len()];
        let pairs = serde_json::to_string(&pairs).map_err(StoreError::corrupt)?;
        let mut tx = self.pool.begin().await?;
        let everything = SkillUsageFilter::default();
        let stats = usage_in(&mut tx, window, &everything, Some(skill))
            .await?
            .pop();
        let previous_calls = previous_calls(&mut tx, skill, window).await?;
        let repositories = per_repository(&mut tx, skill, window).await?;
        // The `CROSS JOIN` keeps the buckets outside: one index range each.
        let rows = sqlx::query!(
            r#"WITH b AS (
                   SELECT CAST(key AS INTEGER) AS bucket,
                          CAST(json_extract(value, '$[0]') AS INTEGER) AS s,
                          CAST(json_extract(value, '$[1]') AS INTEGER) AS e
                   FROM json_each(?1)
               )
               SELECT b.bucket AS "bucket!: i64",
                      COALESCE(SUM(c.outcome = 'success'), 0) AS "success!: i64",
                      COALESCE(SUM(c.outcome = 'error'), 0) AS "error!: i64",
                      COALESCE(SUM(c.outcome = 'abandoned'), 0) AS "abandoned!: i64",
                      COALESCE(SUM(c.outcome IS NULL), 0) AS "none!: i64"
               FROM b CROSS JOIN skill_calls c
               WHERE c.skill = ?2 AND c.called_at >= b.s AND c.called_at < b.e
                 AND (?3 IS NULL OR c.agent = ?3)
               GROUP BY b.bucket"#,
            pairs,
            skill,
            window.agent,
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        for row in rows {
            let index = usize::try_from(row.bucket).map_err(StoreError::corrupt)?;
            if let Some(bucket) = buckets.get_mut(index) {
                *bucket = SkillOutcomeCounts {
                    success: count(row.success)?,
                    error: count(row.error)?,
                    abandoned: count(row.abandoned)?,
                    none: count(row.none)?,
                };
            }
        }
        Ok(SkillUsageOf {
            stats,
            buckets,
            previous_calls,
            repositories,
        })
    }

    /// One page of a skill's calls in `window`, newest first, after `after`.
    pub async fn page_skill_calls(
        &self,
        skill: &str,
        window: &SkillUsageWindow,
        after: Option<SkillCallPageKey>,
        limit: u32,
    ) -> Result<SkillCallsPage, StoreError> {
        let (before_at, before_id) = after.map(|(at, id)| (at.0, id)).unzip();
        // One row more than asked for says whether there is a next page.
        let fetch = i64::from(limit) + 1;
        let rows = sqlx::query!(
            r#"SELECT c.id AS "id!: i64", c.called_at AS "called_at!: i64",
                      c.agent AS "agent!: String", c.call_path AS "call_path!: String",
                      c.outcome AS "outcome?: String", c.session_id AS "session_id!: String",
                      c.remote AS "remote?: String", c.branch AS "branch?: String",
                      r.id AS "repository_id?: String", r.name AS "repository_name?: String",
                      ch.id AS "chat_id?: String", ch.title AS "chat_title?: String",
                      pr.id AS "run_id?: String", p.id AS "plan_id?: String",
                      p.title AS "plan_title?: String", pr.status AS "run_status?: String",
                      pr.settled_reason AS "run_reason?: String",
                      -- The run's last skill call: in its last session, with none after it.
                      NOT EXISTS (
                          SELECT 1 FROM run_agent_sessions mine
                          JOIN run_agent_sessions later ON later.run_id = mine.run_id
                           AND later.started_at > mine.started_at
                          WHERE mine.run_id = pr.id AND mine.session_id = c.session_id)
                      AND NOT EXISTS (
                          SELECT 1 FROM skill_calls n
                          WHERE n.agent = c.agent AND n.session_id = c.session_id
                            AND (n.called_at, n.id) > (c.called_at, c.id)) AS "last!: bool"
               FROM skill_calls c
               LEFT JOIN repositories r ON r.remote_url = c.remote
               LEFT JOIN chats ch ON ch.id = (
                   SELECT s.chat_id FROM chat_sessions s
                   JOIN chats live ON live.id = s.chat_id AND live.deleted_at IS NULL
                   WHERE s.session_id = c.session_id
                   ORDER BY s.started_at DESC LIMIT 1)
               LEFT JOIN plan_runs pr ON pr.id = (
                   SELECT a.run_id FROM run_agent_sessions a
                   WHERE a.session_id = c.session_id
                   ORDER BY a.started_at DESC LIMIT 1)
               LEFT JOIN plans p ON p.id = pr.plan_id
               WHERE c.skill = ?1 AND c.called_at >= ?2 AND c.called_at < ?3
                 AND (?4 IS NULL OR c.agent = ?4)
                 AND (?5 IS NULL OR (c.called_at, c.id) < (?5, ?6))
               ORDER BY c.called_at DESC, c.id DESC
               LIMIT ?7"#,
            skill,
            window.start.0,
            window.end.0,
            window.agent,
            before_at,
            before_id,
            fetch,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut items = rows
            .into_iter()
            .map(|row| {
                let repository = row
                    .remote
                    .map(|remote| {
                        Ok::<_, StoreError>(SkillCallRepository {
                            remote,
                            id: row
                                .repository_id
                                .map(|id| id.parse().map_err(StoreError::corrupt))
                                .transpose()?,
                            name: row.repository_name,
                        })
                    })
                    .transpose()?;
                let chat = row
                    .chat_id
                    .zip(row.chat_title)
                    .map(|(id, title)| {
                        Ok::<_, StoreError>(SkillCallChat {
                            id: id.parse().map_err(StoreError::corrupt)?,
                            title,
                        })
                    })
                    .transpose()?;
                let outcome = row
                    .outcome
                    .map(|outcome| outcome.parse().map_err(StoreError::corrupt))
                    .transpose()?;
                let note = match row.run_status {
                    Some(status) if row.last && outcome != Some(SkillOutcome::Success) => run_note(
                        status.parse().map_err(StoreError::corrupt)?,
                        row.run_reason.as_deref(),
                    ),
                    _ => None,
                };
                let run = row
                    .run_id
                    .zip(row.plan_id.zip(row.plan_title))
                    .map(|(id, (plan_id, plan_title))| {
                        Ok::<_, StoreError>(SkillCallRun {
                            id: id.parse().map_err(StoreError::corrupt)?,
                            plan_id: plan_id.parse().map_err(StoreError::corrupt)?,
                            plan_title,
                        })
                    })
                    .transpose()?;
                Ok(SkillCallEntry {
                    id: row.id,
                    called_at: UnixMillis(row.called_at),
                    agent: row.agent,
                    path: row.call_path.parse().map_err(StoreError::corrupt)?,
                    outcome,
                    session_id: row.session_id,
                    repository,
                    branch: row.branch,
                    chat,
                    run,
                    note,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        let limit = usize::try_from(limit).map_err(StoreError::corrupt)?;
        let next = if items.len() > limit {
            items.truncate(limit);
            items.last().map(|call| (call.called_at, call.id))
        } else {
            None
        };
        Ok(SkillCallsPage { items, next })
    }
}
