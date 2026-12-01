//! The `agent_accounts` table: the logins a chat turn or a task session was billed to.

use std::collections::HashMap;

use ot_api::domain::{AgentAccountId, AgentAccountIdentity, AgentAccountRecord, UnixMillis};
use sqlx::SqliteConnection;

use crate::{Store, StoreError};

/// An `agent_accounts` row as SQLite returns it.
struct AccountRow {
    id: String,
    provider: String,
    external_account_id: String,
    credential_kind: String,
    email: Option<String>,
    org_id: Option<String>,
    org_name: Option<String>,
    plan: Option<String>,
    first_seen_at: i64,
    last_seen_at: i64,
}

impl TryFrom<AccountRow> for AgentAccountRecord {
    type Error = StoreError;

    fn try_from(row: AccountRow) -> Result<Self, StoreError> {
        let kind = format!("\"{}\"", row.credential_kind);
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            provider: row.provider,
            external_account_id: row.external_account_id,
            credential_kind: serde_json::from_str(&kind).map_err(StoreError::corrupt)?,
            email: row.email,
            org_id: row.org_id,
            org_name: row.org_name,
            plan: row.plan,
            first_seen_at: UnixMillis(row.first_seen_at),
            last_seen_at: UnixMillis(row.last_seen_at),
        })
    }
}

/// Record that `identity` was seen now: insert the account, or refresh the one with the same
/// (provider, external account id). Its id and first-seen time are kept; the email and
/// organisation are kept when the new sighting does not report them; the credential kind and plan
/// take the latest value.
pub(crate) async fn upsert_agent_account_in(
    conn: &mut SqliteConnection,
    identity: &AgentAccountIdentity,
) -> Result<AgentAccountRecord, StoreError> {
    let id = AgentAccountId::new_v7().to_string();
    let kind = identity.credential_kind.as_str();
    let now = UnixMillis::now().0;
    let row = sqlx::query_as!(
        AccountRow,
        r#"INSERT INTO agent_accounts (id, provider, external_account_id, credential_kind, email,
                                       org_id, org_name, plan, first_seen_at, last_seen_at)
           VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
           ON CONFLICT (provider, external_account_id) DO UPDATE SET
               credential_kind = excluded.credential_kind,
               email = COALESCE(excluded.email, email),
               org_id = COALESCE(excluded.org_id, org_id),
               org_name = COALESCE(excluded.org_name, org_name),
               plan = excluded.plan,
               last_seen_at = MAX(last_seen_at, excluded.last_seen_at)
           RETURNING id AS "id!", provider AS "provider!",
                     external_account_id AS "external_account_id!",
                     credential_kind AS "credential_kind!", email, org_id, org_name, plan,
                     first_seen_at AS "first_seen_at!", last_seen_at AS "last_seen_at!""#,
        id,
        identity.provider,
        identity.external_account_id,
        kind,
        identity.email,
        identity.org_id,
        identity.org_name,
        identity.plan,
        now,
    )
    .fetch_one(conn)
    .await?;
    AgentAccountRecord::try_from(row)
}

pub(crate) async fn get_agent_account_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<AgentAccountRecord>, StoreError> {
    sqlx::query_as!(
        AccountRow,
        r#"SELECT id AS "id!", provider AS "provider!",
                  external_account_id AS "external_account_id!",
                  credential_kind AS "credential_kind!", email, org_id, org_name, plan,
                  first_seen_at AS "first_seen_at!", last_seen_at AS "last_seen_at!"
           FROM agent_accounts WHERE id = ?1"#,
        id,
    )
    .fetch_optional(conn)
    .await?
    .map(AgentAccountRecord::try_from)
    .transpose()
}

/// The account of the latest task session of `plan_id` that began in `[from, until]` (`until` open
/// while the run is): what a plan run was billed to. Sessions carry the account; a run does not.
pub(crate) async fn latest_session_account_in(
    conn: &mut SqliteConnection,
    plan_id: &str,
    from: i64,
    until: Option<i64>,
) -> Result<Option<AgentAccountRecord>, StoreError> {
    sqlx::query_as!(
        AccountRow,
        r#"SELECT a.id AS "id!", a.provider AS "provider!",
                  a.external_account_id AS "external_account_id!",
                  a.credential_kind AS "credential_kind!", a.email, a.org_id, a.org_name, a.plan,
                  a.first_seen_at AS "first_seen_at!", a.last_seen_at AS "last_seen_at!"
           FROM work_sessions s JOIN agent_accounts a ON a.id = s.agent_account_id
           WHERE s.plan_id = ?1 AND s.started_at >= ?2 AND (?3 IS NULL OR s.started_at <= ?3)
           ORDER BY s.started_at DESC, s.id DESC
           LIMIT 1"#,
        plan_id,
        from,
        until,
    )
    .fetch_optional(conn)
    .await?
    .map(AgentAccountRecord::try_from)
    .transpose()
}

/// Accounts looked up once each while a list of turns or sessions is read.
#[derive(Default)]
pub(crate) struct AccountCache(HashMap<String, Option<AgentAccountRecord>>);

impl AccountCache {
    /// The account stored under `id` (None when the row is gone).
    pub(crate) async fn get(
        &mut self,
        conn: &mut SqliteConnection,
        id: &str,
    ) -> Result<Option<AgentAccountRecord>, StoreError> {
        if let Some(known) = self.0.get(id) {
            return Ok(known.clone());
        }
        let found = get_agent_account_in(conn, id).await?;
        self.0.insert(id.to_owned(), found.clone());
        Ok(found)
    }
}

impl Store {
    /// Record that `identity` was seen now (see [`upsert_agent_account_in`]'s rules): the stored
    /// account, new or refreshed.
    pub async fn upsert_agent_account(
        &self,
        identity: &AgentAccountIdentity,
    ) -> Result<AgentAccountRecord, StoreError> {
        let mut conn = self.pool.acquire().await?;
        upsert_agent_account_in(&mut conn, identity).await
    }

    pub async fn get_agent_account(
        &self,
        id: AgentAccountId,
    ) -> Result<Option<AgentAccountRecord>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        get_agent_account_in(&mut conn, &id.to_string()).await
    }

    /// Every account, most recently seen first.
    pub async fn list_agent_accounts(&self) -> Result<Vec<AgentAccountRecord>, StoreError> {
        sqlx::query_as!(
            AccountRow,
            r#"SELECT id AS "id!", provider AS "provider!",
                      external_account_id AS "external_account_id!",
                      credential_kind AS "credential_kind!", email, org_id, org_name, plan,
                      first_seen_at AS "first_seen_at!", last_seen_at AS "last_seen_at!"
               FROM agent_accounts ORDER BY last_seen_at DESC, id DESC"#,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(AgentAccountRecord::try_from)
        .collect()
    }
}
