//! The `worktree_command_approvals` table (OT plan a2a61f62, decisions 14 and 15): the user's
//! approval of a repository's own worktree commands and command lists, one current row per
//! (repository, kind), keyed on the hash of the exact command text.
//!
//! The store only keeps what it is told. Whether a file's command matches an approval is decided
//! by comparing hashes where the command would run.

use ot_api::domain::{
    RepositoryId, SettingsScope, UnixMillis, WorktreeCommandApproval, WorktreeCommandKind,
};

use crate::events::{Change, record_change};
use crate::{Store, StoreError};

struct ApprovalRow {
    kind: String,
    command_hash: String,
    command: String,
    approved_at: i64,
}

impl Store {
    /// The repository's current approvals, at most one per kind.
    pub async fn worktree_command_approvals(
        &self,
        repository: RepositoryId,
    ) -> Result<Vec<WorktreeCommandApproval>, StoreError> {
        let key = repository.to_string();
        let rows = sqlx::query_as!(
            ApprovalRow,
            r#"SELECT kind AS "kind!", command_hash AS "command_hash!", command AS "command!",
                      approved_at AS "approved_at!"
               FROM worktree_command_approvals
               WHERE repository_id = ?1
                 AND kind IN ('create', 'remove', 'worktreeSetup', 'worktreeTeardown')
               ORDER BY kind"#,
            key,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(WorktreeCommandApproval {
                    repository_id: repository,
                    kind: row.kind.parse().map_err(StoreError::corrupt)?,
                    command_hash: row.command_hash,
                    command: row.command,
                    approved_at: UnixMillis(row.approved_at),
                })
            })
            .collect()
    }

    /// The hash of the text approved for one kind, if any.
    pub async fn worktree_command_approved_hash(
        &self,
        repository: RepositoryId,
        kind: WorktreeCommandKind,
    ) -> Result<Option<String>, StoreError> {
        let key = repository.to_string();
        let kind = kind.as_str();
        Ok(sqlx::query_scalar!(
            r#"SELECT command_hash AS "hash!" FROM worktree_command_approvals
               WHERE repository_id = ?1 AND kind = ?2"#,
            key,
            kind,
        )
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Approve exactly `command` (whose hash is `command_hash`) for `kind`, replacing any earlier
    /// approval of that kind. The caller has just read the command from the repository's file and
    /// hashed it. `NOT_FOUND` for a repository that does not exist; records a change event.
    pub async fn approve_worktree_command(
        &self,
        repository: RepositoryId,
        kind: WorktreeCommandKind,
        command_hash: &str,
        command: &str,
    ) -> Result<(), StoreError> {
        let key = repository.to_string();
        let kind_text = kind.as_str();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        let found = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM repositories WHERE id = ?1"#,
            key
        )
        .fetch_one(&mut *tx)
        .await?;
        if found == 0 {
            return Err(StoreError::NotFound("repository"));
        }
        sqlx::query!(
            "INSERT INTO worktree_command_approvals
                 (repository_id, kind, command_hash, command, approved_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (repository_id, kind) DO UPDATE SET
                 command_hash = excluded.command_hash, command = excluded.command,
                 approved_at = excluded.approved_at",
            key,
            kind_text,
            command_hash,
            command,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        let event = record_change(
            &mut tx,
            Change::WorktreeSettingsChanged(SettingsScope::Repository(repository)),
            now,
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(())
    }

    /// Withdraw the approval of one kind. Nothing to withdraw is fine. Records a change event.
    pub async fn revoke_worktree_command(
        &self,
        repository: RepositoryId,
        kind: WorktreeCommandKind,
    ) -> Result<(), StoreError> {
        let key = repository.to_string();
        let kind_text = kind.as_str();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        sqlx::query!(
            "DELETE FROM worktree_command_approvals WHERE repository_id = ?1 AND kind = ?2",
            key,
            kind_text,
        )
        .execute(&mut *tx)
        .await?;
        let event = record_change(
            &mut tx,
            Change::WorktreeSettingsChanged(SettingsScope::Repository(repository)),
            now,
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(())
    }
}
