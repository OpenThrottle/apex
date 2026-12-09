//! The `skill_calls` and `skill_outcomes` tables (plan 01a25698): skill calls and the outcomes
//! skills report, read from the agent CLIs' transcripts, and the per-skill counts `usage.skills`
//! returns.
//!
//! An outcome is tied to the latest call of its skill in its session made at or before it. Both
//! tables keep every row they are given once, and a call's outcome is recomputed for each
//! (agent, session, skill) a write touches, so reading lines in any order, or twice, ends the same.

use std::collections::BTreeSet;

use ot_api::domain::{
    SkillEvent, SkillOutcomeCounts, SkillPathCounts, SkillUsageStats, SkillUsageWindow, UnixMillis,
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

    /// Per skill, the calls made in `window`: how they ended and how they were made. Most called
    /// first, then by name.
    pub async fn skill_usage(
        &self,
        window: &SkillUsageWindow,
    ) -> Result<Vec<SkillUsageStats>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT skill AS "skill!: String", COUNT(*) AS "calls!: i64",
                      COALESCE(SUM(outcome = 'success'), 0) AS "success!: i64",
                      COALESCE(SUM(outcome = 'error'), 0) AS "error!: i64",
                      COALESCE(SUM(outcome = 'abandoned'), 0) AS "abandoned!: i64",
                      COALESCE(SUM(outcome IS NULL), 0) AS "none!: i64",
                      COALESCE(SUM(call_path = 'tool'), 0) AS "tool!: i64",
                      COALESCE(SUM(call_path = 'command'), 0) AS "command!: i64",
                      COALESCE(SUM(call_path = 'subagent'), 0) AS "subagent!: i64",
                      COUNT(DISTINCT agent || ' ' || session_id) AS "sessions!: i64",
                      MAX(called_at) AS "last!: i64"
               FROM skill_calls
               WHERE called_at >= ?1 AND called_at < ?2 AND (?3 IS NULL OR agent = ?3)
               GROUP BY skill
               ORDER BY COUNT(*) DESC, skill"#,
            window.start.0,
            window.end.0,
            window.agent,
        )
        .fetch_all(&self.pool)
        .await?;
        let count = |value: i64| u64::try_from(value).map_err(StoreError::corrupt);
        rows.into_iter()
            .map(|row| {
                Ok(SkillUsageStats {
                    skill: row.skill,
                    calls: count(row.calls)?,
                    outcomes: SkillOutcomeCounts {
                        success: count(row.success)?,
                        error: count(row.error)?,
                        abandoned: count(row.abandoned)?,
                        none: count(row.none)?,
                    },
                    paths: SkillPathCounts {
                        tool: count(row.tool)?,
                        command: count(row.command)?,
                        subagent: count(row.subagent)?,
                    },
                    sessions: count(row.sessions)?,
                    last_called_at: UnixMillis(row.last),
                })
            })
            .collect()
    }
}
