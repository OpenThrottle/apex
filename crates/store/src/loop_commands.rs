//! A repository's loop commands (decisions 3, 4 and 8 of the per-repository loop commands plan):
//! the setting in `repository_loop_commands`, and the approvals of the committed file's lists,
//! which live in `worktree_command_approvals` under the kinds `loopSetup`, `loopValidation` and
//! `loopFinal` (one current row per (repository, list), keyed on the hash of the list's text).
//! The approval of the repository's browser site list is a row of the same table, kind
//! `browserSites`, and that of the file's `verify` block (plan 01a26879) one of kind
//! `loopVerify`.
//!
//! The store only keeps what it is told. Whether a file's list matches an approval is decided by
//! comparing hashes where the list would run.

use ot_api::domain::{
    BROWSER_SITES_APPROVAL_KIND, LOOP_VERIFY_APPROVAL_KIND, LoopCommandList, LoopCommandsSetting,
    LoopListKind, RepositoryId, SettingsScope, UnixMillis,
};

use crate::events::{Change, record_change};
use crate::{Store, StoreError};

struct ListRow {
    list: String,
    commands: String,
    timeout_minutes: Option<i64>,
}

impl Store {
    /// The setting a repository has in otd; every list absent when none was set. `NOT_FOUND` is
    /// not raised for an unknown repository: it simply has nothing set.
    pub async fn loop_commands_setting(
        &self,
        repository: RepositoryId,
    ) -> Result<LoopCommandsSetting, StoreError> {
        let key = repository.to_string();
        let rows = sqlx::query_as!(
            ListRow,
            r#"SELECT list AS "list!", commands AS "commands!", timeout_minutes
               FROM repository_loop_commands WHERE repository_id = ?1"#,
            key,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut setting = LoopCommandsSetting::default();
        for row in rows {
            let kind: LoopListKind = row.list.parse().map_err(StoreError::corrupt)?;
            let list = LoopCommandList {
                commands: serde_json::from_str(&row.commands).map_err(StoreError::corrupt)?,
                timeout_minutes: row
                    .timeout_minutes
                    .map(u32::try_from)
                    .transpose()
                    .map_err(StoreError::corrupt)?,
            };
            match kind {
                LoopListKind::Setup => setting.setup = Some(list),
                LoopListKind::Validation => setting.validation = Some(list),
                LoopListKind::Final => setting.final_validation = Some(list),
            }
        }
        Ok(setting)
    }

    /// Replace the repository's whole setting with `setting`, normalized (blank commands dropped, a
    /// list with nothing in it removed; `INVALID` for a timeout of 0). An empty setting clears it.
    /// Returns what was stored. `NOT_FOUND` for a repository that does not exist; records a change
    /// event.
    pub async fn set_loop_commands_setting(
        &self,
        repository: RepositoryId,
        setting: LoopCommandsSetting,
    ) -> Result<LoopCommandsSetting, StoreError> {
        let setting = setting
            .normalized()
            .map_err(|err| StoreError::Invalid(err.to_string()))?;
        let key = repository.to_string();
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
            "DELETE FROM repository_loop_commands WHERE repository_id = ?1",
            key
        )
        .execute(&mut *tx)
        .await?;
        for kind in LoopListKind::ALL {
            let Some(list) = setting.list(kind) else {
                continue;
            };
            let list_name = kind.as_str();
            let commands = serde_json::to_string(&list.commands).map_err(StoreError::corrupt)?;
            let timeout = list.timeout_minutes.map(i64::from);
            sqlx::query!(
                "INSERT INTO repository_loop_commands
                     (repository_id, list, commands, timeout_minutes)
                 VALUES (?1, ?2, ?3, ?4)",
                key,
                list_name,
                commands,
                timeout,
            )
            .execute(&mut *tx)
            .await?;
        }
        let event = record_change(
            &mut tx,
            Change::WorktreeSettingsChanged(SettingsScope::Repository(repository)),
            now,
        )
        .await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(setting)
    }

    /// The hash of the list text approved for `kind`, if any.
    pub async fn loop_list_approved_hash(
        &self,
        repository: RepositoryId,
        kind: LoopListKind,
    ) -> Result<Option<String>, StoreError> {
        self.approved_list_hash(repository, kind.approval_kind())
            .await
    }

    /// Approve exactly the list `text` (whose hash is `list_hash`) for `kind`, replacing any earlier
    /// approval of that list. The caller has just read the list from the repository's file and
    /// hashed it. `NOT_FOUND` for a repository that does not exist; records a change event.
    pub async fn approve_loop_list(
        &self,
        repository: RepositoryId,
        kind: LoopListKind,
        list_hash: &str,
        text: &str,
    ) -> Result<(), StoreError> {
        self.approve_list(repository, kind.approval_kind(), list_hash, text)
            .await
    }

    /// Withdraw the approval of one list. Nothing to withdraw is fine. Records a change event.
    pub async fn withdraw_loop_list(
        &self,
        repository: RepositoryId,
        kind: LoopListKind,
    ) -> Result<(), StoreError> {
        self.withdraw_list(repository, kind.approval_kind()).await
    }

    /// The hash of the browser site list approved for the repository, if any.
    pub async fn browser_sites_approved_hash(
        &self,
        repository: RepositoryId,
    ) -> Result<Option<String>, StoreError> {
        self.approved_list_hash(repository, BROWSER_SITES_APPROVAL_KIND)
            .await
    }

    /// Approve exactly the site list `text` (whose hash is `list_hash`), as
    /// [`approve_loop_list`](Self::approve_loop_list) does a command list.
    pub async fn approve_browser_sites(
        &self,
        repository: RepositoryId,
        list_hash: &str,
        text: &str,
    ) -> Result<(), StoreError> {
        self.approve_list(repository, BROWSER_SITES_APPROVAL_KIND, list_hash, text)
            .await
    }

    /// Withdraw the approval of the site list. Nothing to withdraw is fine. Records a change event.
    pub async fn revoke_browser_sites(&self, repository: RepositoryId) -> Result<(), StoreError> {
        self.withdraw_list(repository, BROWSER_SITES_APPROVAL_KIND)
            .await
    }

    /// The hash of the `verify` block approved for the repository, if any.
    pub async fn loop_verify_approved_hash(
        &self,
        repository: RepositoryId,
    ) -> Result<Option<String>, StoreError> {
        self.approved_list_hash(repository, LOOP_VERIFY_APPROVAL_KIND)
            .await
    }

    /// Every repository with an approval of its `verify` block, with the approved hash, oldest
    /// approval first. Whether it still matches the file is the caller's to check.
    pub async fn loop_verify_approvals(&self) -> Result<Vec<(RepositoryId, String)>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT repository_id AS "repository_id!", command_hash AS "hash!"
               FROM worktree_command_approvals WHERE kind = ?1
               ORDER BY approved_at, repository_id"#,
            LOOP_VERIFY_APPROVAL_KIND,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let id = row
                    .repository_id
                    .parse::<RepositoryId>()
                    .map_err(StoreError::corrupt)?;
                Ok((id, row.hash))
            })
            .collect()
    }

    /// Approve exactly the `verify` block whose hash is `hash` (`text` is kept for display), as
    /// [`approve_loop_list`](Self::approve_loop_list) does a command list.
    pub async fn approve_loop_verify(
        &self,
        repository: RepositoryId,
        hash: &str,
        text: &str,
    ) -> Result<(), StoreError> {
        self.approve_list(repository, LOOP_VERIFY_APPROVAL_KIND, hash, text)
            .await
    }

    /// Withdraw the approval of the `verify` block. Nothing to withdraw is fine. Records a change
    /// event.
    pub async fn withdraw_loop_verify(&self, repository: RepositoryId) -> Result<(), StoreError> {
        self.withdraw_list(repository, LOOP_VERIFY_APPROVAL_KIND)
            .await
    }

    async fn approved_list_hash(
        &self,
        repository: RepositoryId,
        kind: &str,
    ) -> Result<Option<String>, StoreError> {
        let key = repository.to_string();
        Ok(sqlx::query_scalar!(
            r#"SELECT command_hash AS "hash!" FROM worktree_command_approvals
               WHERE repository_id = ?1 AND kind = ?2"#,
            key,
            kind,
        )
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn approve_list(
        &self,
        repository: RepositoryId,
        kind: &str,
        list_hash: &str,
        text: &str,
    ) -> Result<(), StoreError> {
        let key = repository.to_string();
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
            kind,
            list_hash,
            text,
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

    async fn withdraw_list(&self, repository: RepositoryId, kind: &str) -> Result<(), StoreError> {
        let key = repository.to_string();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        sqlx::query!(
            "DELETE FROM worktree_command_approvals WHERE repository_id = ?1 AND kind = ?2",
            key,
            kind,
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
