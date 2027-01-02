//! Agents' reports about OpenThrottle (plan 01a2d21b): `agent_feedback`. What may be submitted and
//! who may file is `ot-service`'s to decide; that a report is filed once is decided here.

use ot_api::domain::{
    AgentFeedback, AgentFeedbackId, AgentFeedbackKind, AgentFeedbackState, UnixMillis,
};

use crate::events::{Change, record_change};
use crate::{Store, StoreError};

impl Store {
    /// Keep a new report, pending.
    pub async fn add_agent_feedback(&self, report: &AgentFeedback) -> Result<(), StoreError> {
        let id = report.id.to_string();
        let kind = report.kind.as_str();
        let chat_id = report.chat_id.map(|id| id.to_string());
        let turn_id = report.turn_id.map(|id| id.to_string());
        let run_id = report.run_id.map(|id| id.to_string());
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO agent_feedback (id, kind, subject, expected, actual, workaround,
                 user_asked, chat_id, turn_id, run_id, driver, version, title, body, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            id,
            kind,
            report.subject,
            report.expected,
            report.actual,
            report.workaround,
            report.user_asked,
            chat_id,
            turn_id,
            run_id,
            report.driver,
            report.version,
            report.title,
            report.body,
            report.created_at.0,
        )
        .execute(&mut *tx)
        .await?;
        let event = record_change(&mut tx, Change::AgentFeedbackChanged, report.created_at).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(())
    }

    /// Every report, newest first.
    pub async fn agent_feedback(&self) -> Result<Vec<AgentFeedback>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT id, kind, subject, expected, actual, workaround,
                 user_asked AS "user_asked: bool", chat_id, turn_id, run_id, driver, version,
                 title, body, created_at, state, issue_number, issue_url, failure
             FROM agent_feedback ORDER BY created_at DESC, id DESC"#
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let state = match row.state.as_str() {
                    "pending" => AgentFeedbackState::Pending,
                    "filing" => AgentFeedbackState::Filing,
                    "filed" => AgentFeedbackState::Filed {
                        number: row
                            .issue_number
                            .and_then(|number| u64::try_from(number).ok())
                            .unwrap_or_default(),
                        url: row.issue_url.unwrap_or_default(),
                    },
                    "declined" => AgentFeedbackState::Declined,
                    _ => AgentFeedbackState::Failed {
                        reason: row.failure.unwrap_or_default(),
                    },
                };
                Ok(AgentFeedback {
                    id: row.id.parse().map_err(StoreError::corrupt)?,
                    kind: AgentFeedbackKind::parse(&row.kind)
                        .ok_or_else(|| StoreError::corrupt("unknown feedback kind"))?,
                    subject: row.subject,
                    expected: row.expected,
                    actual: row.actual,
                    workaround: row.workaround,
                    user_asked: row.user_asked,
                    chat_id: row
                        .chat_id
                        .map(|id| id.parse())
                        .transpose()
                        .map_err(StoreError::corrupt)?,
                    turn_id: row
                        .turn_id
                        .map(|id| id.parse())
                        .transpose()
                        .map_err(StoreError::corrupt)?,
                    run_id: row
                        .run_id
                        .map(|id| id.parse())
                        .transpose()
                        .map_err(StoreError::corrupt)?,
                    driver: row.driver,
                    version: row.version,
                    title: row.title,
                    body: row.body,
                    created_at: UnixMillis(row.created_at),
                    state,
                })
            })
            .collect()
    }

    /// Take a pending or failed report for filing. `false` when it is neither: of two approvals at
    /// once, one gets `true`.
    pub async fn claim_agent_feedback(&self, id: AgentFeedbackId) -> Result<bool, StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let changed = sqlx::query!(
            "UPDATE agent_feedback SET state = 'filing', failure = NULL
             WHERE id = ?1 AND state IN ('pending', 'failed')",
            id
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        self.commit_agent_feedback(tx, changed == 1).await?;
        Ok(changed == 1)
    }

    /// Decline a pending or failed report. `false` when it is neither.
    pub async fn decline_agent_feedback(&self, id: AgentFeedbackId) -> Result<bool, StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let changed = sqlx::query!(
            "UPDATE agent_feedback SET state = 'declined', failure = NULL
             WHERE id = ?1 AND state IN ('pending', 'failed')",
            id
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        self.commit_agent_feedback(tx, changed == 1).await?;
        Ok(changed == 1)
    }

    /// How filing a claimed report ended: the issue's number and address, or why not.
    pub async fn settle_agent_feedback(
        &self,
        id: AgentFeedbackId,
        outcome: Result<(u64, &str), &str>,
    ) -> Result<(), StoreError> {
        let id = id.to_string();
        let (state, number, url, failure) = match outcome {
            Ok((number, url)) => (
                "filed",
                Some(i64::try_from(number).unwrap_or_default()),
                Some(url),
                None,
            ),
            Err(reason) => ("failed", None, None, Some(reason)),
        };
        let mut tx = self.begin().await?;
        let changed = sqlx::query!(
            "UPDATE agent_feedback SET state = ?2, issue_number = ?3, issue_url = ?4, failure = ?5
             WHERE id = ?1 AND state = 'filing'",
            id,
            state,
            number,
            url,
            failure,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        self.commit_agent_feedback(tx, changed == 1).await
    }

    /// Reports `otd` stopped in the middle of filing, marked failed: whether their issue exists is
    /// not known.
    pub async fn fail_interrupted_agent_feedback(&self) -> Result<(), StoreError> {
        sqlx::query!(
            "UPDATE agent_feedback SET state = 'failed',
                 failure = 'OpenThrottle stopped while filing. Check whether the issue exists \
                            before retrying.'
             WHERE state = 'filing'"
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Commit a write to a report, announcing it when it `changed` one.
    async fn commit_agent_feedback(
        &self,
        mut tx: sqlx::Transaction<'_, sqlx::Sqlite>,
        changed: bool,
    ) -> Result<(), StoreError> {
        let event = if changed {
            let now = UnixMillis::now();
            Some(record_change(&mut tx, Change::AgentFeedbackChanged, now).await?)
        } else {
            None
        };
        tx.commit().await?;
        self.publish_changes(event);
        Ok(())
    }
}
