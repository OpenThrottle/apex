//! The `task_attempts` and `task_turns` tables (plan 01a28f12): what each time the loop worked a
//! task cost and how its gate ended. A value the driver did not report is stored as NULL and read
//! back as `None`, never as 0 or $0.

use ot_api::domain::{
    NewTaskAttempt, NewTaskTurn, RepositoryId, RunId, SessionId, TaskAttempt, TaskAttemptFinish,
    TaskAttemptKind, TaskId, TaskOutcomeRow, TaskTurn, TaskTurnKind, TurnCheck, TurnTokens,
    UnixMillis,
};

use crate::{Store, StoreError};

/// A `task_attempts` row as SQLite returns it, before the domain types check it.
struct AttemptRow {
    session_id: String,
    run_id: String,
    plan_id: String,
    task_id: String,
    kind: String,
    round_id: Option<String>,
    driver: String,
    model: Option<String>,
    effort: Option<String>,
    category: String,
    check_outcome: Option<String>,
    winner_candidate: Option<i64>,
    ending: Option<String>,
    started_at: i64,
    ended_at: Option<i64>,
    agent_ms: i64,
    validation_ms: i64,
}

impl TryFrom<AttemptRow> for TaskAttempt {
    type Error = StoreError;

    fn try_from(row: AttemptRow) -> Result<Self, StoreError> {
        Ok(Self {
            session_id: row.session_id.parse().map_err(StoreError::corrupt)?,
            run_id: row.run_id.parse().map_err(StoreError::corrupt)?,
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            task_id: row.task_id.parse().map_err(StoreError::corrupt)?,
            kind: row.kind.parse().map_err(StoreError::corrupt)?,
            round_id: row
                .round_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            driver: row.driver,
            model: row.model,
            effort: row.effort,
            category: row.category,
            check_outcome: row
                .check_outcome
                .map(|it| it.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            winner_candidate: row.winner_candidate.map(from_stored).transpose()?,
            ending: row
                .ending
                .map(|it| it.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            started_at: UnixMillis(row.started_at),
            ended_at: row.ended_at.map(UnixMillis),
            agent_ms: from_stored(row.agent_ms)?,
            validation_ms: from_stored(row.validation_ms)?,
        })
    }
}

/// A `task_turns` row as SQLite returns it.
struct TurnRow {
    id: i64,
    run_id: String,
    task_id: String,
    attempt_id: Option<String>,
    kind: String,
    candidate: Option<i64>,
    driver: String,
    model: Option<String>,
    effort: Option<String>,
    agent_session_id: Option<String>,
    outcome: String,
    turns: Option<i64>,
    input: Option<i64>,
    output: Option<i64>,
    cache_read: Option<i64>,
    cache_write: Option<i64>,
    cost_usd: Option<f64>,
    started_at: i64,
    duration_ms: i64,
    check_result: Option<String>,
}

impl TryFrom<TurnRow> for TaskTurn {
    type Error = StoreError;

    fn try_from(row: TurnRow) -> Result<Self, StoreError> {
        let tokens = match (row.input, row.output, row.cache_read, row.cache_write) {
            (Some(input), Some(output), Some(cache_read), Some(cache_write)) => Some(TurnTokens {
                input: from_stored(input)?,
                output: from_stored(output)?,
                cache_read: from_stored(cache_read)?,
                cache_write: from_stored(cache_write)?,
            }),
            (None, None, None, None) => None,
            _ => {
                return Err(StoreError::Corrupt(
                    "a turn's tokens are partly null".into(),
                ));
            }
        };
        Ok(Self {
            id: row.id,
            run_id: row.run_id.parse().map_err(StoreError::corrupt)?,
            task_id: row.task_id.parse().map_err(StoreError::corrupt)?,
            attempt_id: row
                .attempt_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            kind: row.kind.parse().map_err(StoreError::corrupt)?,
            candidate: row.candidate.map(from_stored).transpose()?,
            driver: row.driver,
            model: row.model,
            effort: row.effort,
            agent_session_id: row.agent_session_id,
            outcome: row.outcome.parse().map_err(StoreError::corrupt)?,
            turns: row.turns.map(from_stored).transpose()?,
            tokens,
            cost_usd: row.cost_usd,
            started_at: UnixMillis(row.started_at),
            duration_ms: from_stored(row.duration_ms)?,
            check: row
                .check_result
                .map(|it| it.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
        })
    }
}

/// A stored non-negative integer as its domain width.
fn from_stored<T: TryFrom<i64>>(value: i64) -> Result<T, StoreError> {
    T::try_from(value).map_err(|_| StoreError::Corrupt(format!("{value} is out of range")))
}

/// A count to store, refused when SQLite's INTEGER cannot hold it.
fn to_stored(value: impl Into<u64>, what: &str) -> Result<i64, StoreError> {
    let value = value.into();
    i64::try_from(value).map_err(|_| StoreError::Invalid(format!("{what} {value} is too large")))
}

impl Store {
    /// Record that the loop began working a task in work session `new.session_id`. The plan, task
    /// and start are the session's. A review attempt names its round; no other kind may.
    pub async fn begin_task_attempt(&self, new: NewTaskAttempt) -> Result<TaskAttempt, StoreError> {
        if (new.kind == TaskAttemptKind::Review) != new.round_id.is_some() {
            return Err(StoreError::Invalid(
                "a review attempt, and only one, names its review round".to_owned(),
            ));
        }
        let session_id = new.session_id.to_string();
        let run_id = new.run_id.to_string();
        let kind = new.kind.as_str();
        let round_id = new.round_id.map(|id| id.to_string());
        let inserted = sqlx::query!(
            "INSERT INTO task_attempts
                 (session_id, run_id, plan_id, task_id, kind, round_id, driver, model, effort,
                  category, started_at)
             SELECT s.id, ?2, s.plan_id, s.task_id, ?3, ?4, ?5, ?6, ?7, ?8, s.started_at
             FROM work_sessions s WHERE s.id = ?1",
            session_id,
            run_id,
            kind,
            round_id,
            new.driver,
            new.model,
            new.effort,
            new.category,
        )
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::or_missing(err, "run"))?;
        if inserted.rows_affected() == 0 {
            return Err(StoreError::NotFound("session"));
        }
        self.task_attempt(new.session_id)
            .await?
            .ok_or(StoreError::NotFound("task attempt"))
    }

    /// Record how the attempt in work session `id` ended. An attempt ends once; a model already
    /// known is kept over `finish.model`.
    pub async fn finish_task_attempt(
        &self,
        id: SessionId,
        finish: TaskAttemptFinish,
    ) -> Result<TaskAttempt, StoreError> {
        let session_id = id.to_string();
        let ending = finish.ending.as_str();
        let check_outcome = finish.check_outcome.map(|it| it.as_str());
        let winner = finish.winner_candidate.map(i64::from);
        let agent_ms = to_stored(finish.agent_ms, "agent time")?;
        let validation_ms = to_stored(finish.validation_ms, "validation time")?;
        let now = UnixMillis::now().0;
        let updated = sqlx::query!(
            "UPDATE task_attempts
             SET ending = ?2, check_outcome = ?3, winner_candidate = ?4,
                 model = coalesce(model, ?5), agent_ms = ?6, validation_ms = ?7, ended_at = ?8
             WHERE session_id = ?1 AND ended_at IS NULL",
            session_id,
            ending,
            check_outcome,
            winner,
            finish.model,
            agent_ms,
            validation_ms,
            now,
        )
        .execute(&self.pool)
        .await?;
        let attempt = self
            .task_attempt(id)
            .await?
            .ok_or(StoreError::NotFound("task attempt"))?;
        if updated.rows_affected() == 0 {
            return Err(StoreError::Invalid(
                "the attempt has already ended".to_owned(),
            ));
        }
        Ok(attempt)
    }

    /// Record one agent turn. A final-gate fix belongs to no attempt and every other kind to one;
    /// a race candidate, and only one, has its index.
    pub async fn record_task_turn(&self, new: NewTaskTurn) -> Result<TaskTurn, StoreError> {
        if (new.kind == TaskTurnKind::FinalFix) != new.attempt_id.is_none() {
            return Err(StoreError::Invalid(
                "a final-gate fix turn, and only one, has no attempt".to_owned(),
            ));
        }
        if (new.kind == TaskTurnKind::RaceCandidate) != new.candidate.is_some() {
            return Err(StoreError::Invalid(
                "a race candidate's turn, and only one, has a candidate index".to_owned(),
            ));
        }
        if new
            .cost_usd
            .is_some_and(|cost| !cost.is_finite() || cost < 0.0)
        {
            return Err(StoreError::Invalid(
                "a turn's cost is a non-negative amount".to_owned(),
            ));
        }
        let run_id = new.run_id.to_string();
        let task_id = new.task_id.to_string();
        let attempt_id = new.attempt_id.map(|id| id.to_string());
        let kind = new.kind.as_str();
        let candidate = new.candidate.map(i64::from);
        let outcome = new.outcome.as_str();
        let turns = new.turns.map(i64::from);
        let tokens = new
            .tokens
            .map(|t| -> Result<_, StoreError> {
                Ok((
                    to_stored(t.input, "input tokens")?,
                    to_stored(t.output, "output tokens")?,
                    to_stored(t.cache_read, "cache read tokens")?,
                    to_stored(t.cache_write, "cache write tokens")?,
                ))
            })
            .transpose()?;
        let (input, output, cache_read, cache_write) = match tokens {
            Some((i, o, r, w)) => (Some(i), Some(o), Some(r), Some(w)),
            None => (None, None, None, None),
        };
        let duration_ms = to_stored(new.duration_ms, "turn duration")?;
        let check = new.check.map(|it| it.as_str());
        let id = sqlx::query_scalar!(
            r#"INSERT INTO task_turns
                 (run_id, task_id, attempt_id, kind, candidate, driver, model, effort,
                  agent_session_id, outcome, turns, input, output, cache_read, cache_write,
                  cost_usd, started_at, duration_ms, check_result)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                     ?18, ?19)
             RETURNING id AS "id!: i64""#,
            run_id,
            task_id,
            attempt_id,
            kind,
            candidate,
            new.driver,
            new.model,
            new.effort,
            new.agent_session_id,
            outcome,
            turns,
            input,
            output,
            cache_read,
            cache_write,
            new.cost_usd,
            new.started_at.0,
            duration_ms,
            check,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|err| StoreError::or_missing(err, "run, task or attempt"))?;
        Ok(TaskTurn {
            id,
            run_id: new.run_id,
            task_id: new.task_id,
            attempt_id: new.attempt_id,
            kind: new.kind,
            candidate: new.candidate,
            driver: new.driver,
            model: new.model,
            effort: new.effort,
            agent_session_id: new.agent_session_id,
            outcome: new.outcome,
            turns: new.turns,
            tokens: new.tokens,
            cost_usd: new.cost_usd,
            started_at: new.started_at,
            duration_ms: new.duration_ms,
            check: new.check,
        })
    }

    /// Record what the validation that followed turn `id` found, once it ran.
    pub async fn set_task_turn_check(&self, id: i64, check: TurnCheck) -> Result<(), StoreError> {
        let check = check.as_str();
        let updated = sqlx::query!(
            "UPDATE task_turns SET check_result = ?2 WHERE id = ?1",
            id,
            check,
        )
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(StoreError::NotFound("task turn"));
        }
        Ok(())
    }

    /// The attempt recorded for work session `id`, if the loop recorded one.
    pub async fn task_attempt(&self, id: SessionId) -> Result<Option<TaskAttempt>, StoreError> {
        let id = id.to_string();
        let row = sqlx::query_as!(
            AttemptRow,
            "SELECT session_id, run_id, plan_id, task_id, kind, round_id, driver, model, effort,
                    category, check_outcome, winner_candidate, ending, started_at, ended_at,
                    agent_ms, validation_ms
             FROM task_attempts WHERE session_id = ?1",
            id,
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(TaskAttempt::try_from).transpose()
    }

    /// A run's attempts, oldest first.
    pub async fn task_attempts_of_run(
        &self,
        run_id: RunId,
    ) -> Result<Vec<TaskAttempt>, StoreError> {
        let run_id = run_id.to_string();
        let rows = sqlx::query_as!(
            AttemptRow,
            "SELECT session_id, run_id, plan_id, task_id, kind, round_id, driver, model, effort,
                    category, check_outcome, winner_candidate, ending, started_at, ended_at,
                    agent_ms, validation_ms
             FROM task_attempts WHERE run_id = ?1
             ORDER BY started_at, session_id",
            run_id,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(TaskAttempt::try_from).collect()
    }

    /// A task's turns across every run, oldest first.
    pub async fn task_turns_of_task(&self, task_id: TaskId) -> Result<Vec<TaskTurn>, StoreError> {
        let task_id = task_id.to_string();
        let rows = sqlx::query_as!(
            TurnRow,
            "SELECT id, run_id, task_id, attempt_id, kind, candidate, driver, model, effort,
                    agent_session_id, outcome, turns, input, output, cache_read, cache_write,
                    cost_usd, started_at, duration_ms, check_result
             FROM task_turns WHERE task_id = ?1
             ORDER BY started_at, id",
            task_id,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(TaskTurn::try_from).collect()
    }

    /// A run's turns, oldest first.
    pub async fn task_turns_of_run(&self, run_id: RunId) -> Result<Vec<TaskTurn>, StoreError> {
        let run_id = run_id.to_string();
        let rows = sqlx::query_as!(
            TurnRow,
            "SELECT id, run_id, task_id, attempt_id, kind, candidate, driver, model, effort,
                    agent_session_id, outcome, turns, input, output, cache_read, cache_write,
                    cost_usd, started_at, duration_ms, check_result
             FROM task_turns WHERE run_id = ?1
             ORDER BY started_at, id",
            run_id,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(TaskTurn::try_from).collect()
    }

    /// One row per task whose first pass (its first `task` or `race` attempt in a run) ended in
    /// `[start, end)`, oldest first, with that run's totals for the task over every turn and
    /// attempt. With `repository`, only the tasks of that repository's plans.
    pub async fn task_outcomes(
        &self,
        start: UnixMillis,
        end: UnixMillis,
        repository: Option<RepositoryId>,
    ) -> Result<Vec<TaskOutcomeRow>, StoreError> {
        let repository = repository.map(|id| id.to_string());
        let rows = sqlx::query!(
            r#"WITH firsts AS (
                   SELECT run_id, plan_id, task_id, driver, model, category, check_outcome, ended_at,
                          ROW_NUMBER() OVER (
                              PARTITION BY run_id, task_id ORDER BY started_at, session_id) AS n
                   FROM task_attempts
                   WHERE kind IN ('task', 'race')
               ),
               turns AS (
                   SELECT run_id, task_id,
                          COUNT(*) AS turn_rows,
                          SUM(cost_usd) AS cost_usd,
                          SUM(cost_usd IS NULL) AS unknown_cost,
                          SUM(turns) AS turns,
                          SUM(turns IS NULL) AS unknown_turns,
                          SUM(input + output + cache_read + cache_write) AS tokens,
                          SUM(input IS NULL) AS unknown_tokens,
                          SUM(CASE WHEN kind = 'final_fix' THEN duration_ms ELSE 0 END) AS fix_ms
                   FROM task_turns
                   GROUP BY run_id, task_id
               ),
               spans AS (
                   SELECT run_id, task_id, SUM(ended_at - started_at) AS ms
                   FROM task_attempts
                   WHERE ended_at IS NOT NULL
                   GROUP BY run_id, task_id
               )
               SELECT f.run_id AS "run_id!: String",
                      f.plan_id AS "plan_id!: String",
                      f.task_id AS "task_id!: String",
                      f.driver AS "driver!: String",
                      f.model AS "model?: String",
                      f.category AS "category!: String",
                      f.check_outcome AS "check_outcome?: String",
                      f.ended_at AS "ended_at!: i64",
                      COALESCE(t.turn_rows, 0) AS "turn_rows!: i64",
                      t.cost_usd AS "cost_usd?: f64",
                      COALESCE(t.unknown_cost, 0) AS "unknown_cost!: i64",
                      t.turns AS "turns?: i64",
                      COALESCE(t.unknown_turns, 0) AS "unknown_turns!: i64",
                      t.tokens AS "tokens?: i64",
                      COALESCE(t.unknown_tokens, 0) AS "unknown_tokens!: i64",
                      COALESCE(s.ms, 0) + COALESCE(t.fix_ms, 0) AS "wall_ms!: i64"
               FROM firsts f
               JOIN plans p ON p.id = f.plan_id
               LEFT JOIN turns t ON t.run_id = f.run_id AND t.task_id = f.task_id
               LEFT JOIN spans s ON s.run_id = f.run_id AND s.task_id = f.task_id
               WHERE f.n = 1 AND f.ended_at IS NOT NULL AND f.ended_at >= ?1 AND f.ended_at < ?2
                 AND (?3 IS NULL OR p.repository_id = ?3)
               ORDER BY f.ended_at, f.run_id, f.task_id"#,
            start.0,
            end.0,
            repository,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(TaskOutcomeRow {
                    run_id: row.run_id.parse().map_err(StoreError::corrupt)?,
                    plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
                    task_id: row.task_id.parse().map_err(StoreError::corrupt)?,
                    driver: row.driver,
                    model: row.model,
                    category: row.category,
                    check_outcome: row
                        .check_outcome
                        .map(|it| it.parse())
                        .transpose()
                        .map_err(StoreError::corrupt)?,
                    ended_at: UnixMillis(row.ended_at),
                    turn_rows: from_stored(row.turn_rows)?,
                    cost_usd: row.cost_usd,
                    unknown_cost_turns: from_stored(row.unknown_cost)?,
                    turns: row.turns.map(from_stored).transpose()?,
                    unknown_turn_count_turns: from_stored(row.unknown_turns)?,
                    tokens: row.tokens.map(from_stored).transpose()?,
                    unknown_token_turns: from_stored(row.unknown_tokens)?,
                    wall_ms: from_stored(row.wall_ms)?,
                })
            })
            .collect()
    }
}
