//! "Always allow in this repository" rules (migration 0116).
//!
//! A rule belongs to one repository and is read by id and repository together.
//! [`Store::record_permission_request`] reads the rules of the thread's repositories inside its own
//! transaction, as it does the thread's rules, so a revoke commits before the next request is
//! recorded and is seen by it.

use ot_api::domain::{
    CheckoutId, RepositoryId, RepositoryRule, RepositoryRuleId, RuleKind, RuleSpec, ThreadCheckout,
    UnixMillis,
};

use crate::{Store, StoreError};

struct RuleRow {
    id: String,
    repository_id: String,
    tool: String,
    kind: String,
    value: String,
    created_at: i64,
}

impl TryFrom<RuleRow> for RepositoryRule {
    type Error = StoreError;

    fn try_from(row: RuleRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
            spec: RuleSpec {
                tool: row.tool,
                kind: RuleKind::parse(&row.kind)
                    .ok_or_else(|| StoreError::corrupt(format!("rule kind {}", row.kind)))?,
                value: row.value,
            },
            created_at: UnixMillis(row.created_at),
        })
    }
}

/// The rules of `repository_id`, oldest first, on `conn`.
pub(crate) async fn repository_rules_in(
    conn: &mut sqlx::SqliteConnection,
    repository_id: RepositoryId,
) -> Result<Vec<RepositoryRule>, StoreError> {
    let repository = repository_id.to_string();
    sqlx::query_as!(
        RuleRow,
        r#"SELECT id AS "id!", repository_id AS "repository_id!", tool AS "tool!",
                  kind AS "kind!", value AS "value!", created_at AS "created_at!"
           FROM repository_rules WHERE repository_id = ?1 ORDER BY created_at, id"#,
        repository,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(RepositoryRule::try_from)
    .collect()
}

/// The checkouts `targets` names, each with its repository, on `conn`. One that is no longer
/// registered is left out.
pub(crate) async fn thread_checkouts_in(
    conn: &mut sqlx::SqliteConnection,
    targets: &[CheckoutId],
) -> Result<Vec<ThreadCheckout>, StoreError> {
    let mut found = Vec::with_capacity(targets.len());
    for target in targets {
        let id = target.to_string();
        let row = sqlx::query!(
            r#"SELECT repository_id AS "repository_id!", path AS "path!"
               FROM repository_checkouts WHERE id = ?1"#,
            id,
        )
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(row) = row {
            found.push(ThreadCheckout {
                repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
                path: row.path,
            });
        }
    }
    Ok(found)
}

impl Store {
    /// The checkouts a turn with `targets` works in, for forming a repository rule.
    pub async fn thread_checkouts(
        &self,
        targets: &[CheckoutId],
    ) -> Result<Vec<ThreadCheckout>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        thread_checkouts_in(&mut conn, targets).await
    }

    /// Always allow `spec` in the repository. Allowing the same thing again keeps the one rule
    /// (and returns it). `NotFound("repository")` when it does not exist.
    pub async fn add_repository_rule(
        &self,
        repository_id: RepositoryId,
        spec: &RuleSpec,
    ) -> Result<RepositoryRule, StoreError> {
        let repository = repository_id.to_string();
        let id = RepositoryRuleId::new_v7().to_string();
        let kind = spec.kind.as_str();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO repository_rules (id, repository_id, tool, kind, value, created_at)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6
             WHERE EXISTS (SELECT 1 FROM repositories WHERE id = ?2)
             ON CONFLICT (repository_id, tool, kind, value) DO NOTHING",
            id,
            repository,
            spec.tool,
            kind,
            spec.value,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let stored = sqlx::query_as!(
            RuleRow,
            r#"SELECT id AS "id!", repository_id AS "repository_id!", tool AS "tool!",
                      kind AS "kind!", value AS "value!", created_at AS "created_at!"
               FROM repository_rules
               WHERE repository_id = ?1 AND tool = ?2 AND kind = ?3 AND value = ?4"#,
            repository,
            spec.tool,
            kind,
            spec.value,
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(StoreError::NotFound("repository"))?;
        tx.commit().await?;
        stored.try_into()
    }

    /// The repository's rules, oldest first.
    pub async fn list_repository_rules(
        &self,
        repository_id: RepositoryId,
    ) -> Result<Vec<RepositoryRule>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        repository_rules_in(&mut conn, repository_id).await
    }

    /// Revoke one rule of the repository. `NotFound("rule")` when it has no such rule, which is
    /// also what another repository's rule id gets.
    pub async fn revoke_repository_rule(
        &self,
        repository_id: RepositoryId,
        rule_id: RepositoryRuleId,
    ) -> Result<(), StoreError> {
        let (repository, rule) = (repository_id.to_string(), rule_id.to_string());
        let removed = sqlx::query!(
            "DELETE FROM repository_rules WHERE id = ?1 AND repository_id = ?2",
            rule,
            repository,
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        if removed == 0 {
            return Err(StoreError::NotFound("rule"));
        }
        Ok(())
    }
}
