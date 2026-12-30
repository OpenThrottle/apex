//! The `shared_action_states` table (plan 01a2bf50): what the user decided about the actions a
//! repository shares in its `.openthrottle/project.json`: the approval, whether it is hidden, and
//! a personal shortcut.
//!
//! The actions themselves are in the file, which the store never reads. A state is keyed by the
//! repository and the action's name in ASCII lower case, and stays when the action leaves the file
//! (another branch checked out, say), so it is there again when the action is. Whether the file's
//! action matches the approval is decided by comparing hashes where it would run.

use ot_api::domain::{ActionShortcut, RepositoryId, UnixMillis};

use crate::error::ProjectActionRefusal;
use crate::events::{Change, record_change};
use crate::{Store, StoreError};

/// What the user decided about one shared action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedActionState {
    /// In ASCII lower case.
    pub name: String,
    /// The hash of what was approved, if it was.
    pub approved_hash: Option<String>,
    /// What was approved, as the caller wrote it down.
    pub approved_text: Option<String>,
    pub hidden: bool,
    pub shortcut: Option<ActionShortcut>,
}

struct StateRow {
    name: String,
    approved_hash: Option<String>,
    approved_text: Option<String>,
    hidden: bool,
    shortcut: Option<String>,
}

/// Make `shortcut` free among the repository's shared actions: refused when one of `visible`, the
/// names of those the user can see, has it. Any other holder left the file or is replaced by an own
/// action, and gives it up rather than block it unseen.
pub(crate) async fn claim_from_shared<'a>(
    conn: &mut sqlx::SqliteConnection,
    repository: &str,
    shortcut: &str,
    mut visible: impl Iterator<Item = &'a String>,
) -> Result<(), StoreError> {
    let holder = sqlx::query_scalar!(
        r#"SELECT name AS "name!" FROM shared_action_states
           WHERE repository_id = ?1 AND shortcut = ?2"#,
        repository,
        shortcut,
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(holder) = holder else {
        return Ok(());
    };
    if let Some(action) = visible.find(|name| name.eq_ignore_ascii_case(&holder)) {
        return Err(ProjectActionRefusal::ShortcutTaken {
            shortcut: shortcut.to_owned(),
            action: action.clone(),
        }
        .into());
    }
    sqlx::query!(
        "UPDATE shared_action_states SET shortcut = NULL WHERE repository_id = ?1 AND name = ?2",
        repository,
        holder,
    )
    .execute(conn)
    .await?;
    Ok(())
}

impl Store {
    /// The states kept for a repository's shared actions, by name; none for one the user left
    /// alone.
    pub async fn shared_action_states(
        &self,
        repository: RepositoryId,
    ) -> Result<Vec<SharedActionState>, StoreError> {
        let key = repository.to_string();
        sqlx::query_as!(
            StateRow,
            r#"SELECT name AS "name!", approved_hash, approved_text,
                      hidden AS "hidden!: bool", shortcut
               FROM shared_action_states WHERE repository_id = ?1 ORDER BY name"#,
            key,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(SharedActionState {
                name: row.name,
                approved_hash: row.approved_hash,
                approved_text: row.approved_text,
                hidden: row.hidden,
                shortcut: row
                    .shortcut
                    .as_deref()
                    .map(ActionShortcut::from_stored)
                    .transpose()
                    .map_err(StoreError::corrupt)?,
            })
        })
        .collect()
    }

    /// Approve the shared action `name` as `text`, whose hash is `hash`, replacing any earlier
    /// approval. The caller has just read the action from the file and hashed it.
    pub async fn approve_shared_action(
        &self,
        repository: RepositoryId,
        name: &str,
        hash: &str,
        text: &str,
    ) -> Result<(), StoreError> {
        let key = repository.to_string();
        let name = name.to_ascii_lowercase();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO shared_action_states
                 (repository_id, name, approved_hash, approved_text, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (repository_id, name) DO UPDATE SET
                 approved_hash = excluded.approved_hash, approved_text = excluded.approved_text,
                 updated_at = excluded.updated_at",
            key,
            name,
            hash,
            text,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        self.finish_shared_action(tx, repository, now).await
    }

    /// Withdraw the approval of the shared action `name`. Nothing to withdraw is fine.
    pub async fn revoke_shared_action(
        &self,
        repository: RepositoryId,
        name: &str,
    ) -> Result<(), StoreError> {
        let key = repository.to_string();
        let name = name.to_ascii_lowercase();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        sqlx::query!(
            "UPDATE shared_action_states
             SET approved_hash = NULL, approved_text = NULL, updated_at = ?3
             WHERE repository_id = ?1 AND name = ?2",
            key,
            name,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        self.finish_shared_action(tx, repository, now).await
    }

    /// Hide the shared action `name`, or show it again.
    pub async fn set_shared_action_hidden(
        &self,
        repository: RepositoryId,
        name: &str,
        hidden: bool,
    ) -> Result<(), StoreError> {
        let key = repository.to_string();
        let name = name.to_ascii_lowercase();
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO shared_action_states (repository_id, name, hidden, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (repository_id, name) DO UPDATE SET
                 hidden = excluded.hidden, updated_at = excluded.updated_at",
            key,
            name,
            hidden,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        self.finish_shared_action(tx, repository, now).await
    }

    /// Give the shared action `name` a personal shortcut, or take it away. Refused as a
    /// [`ProjectActionRefusal`] when an own action has it, or another of `visible`, the names of
    /// the shared actions the user can see now.
    pub async fn set_shared_action_shortcut(
        &self,
        repository: RepositoryId,
        name: &str,
        shortcut: Option<&ActionShortcut>,
        visible: &[String],
    ) -> Result<(), StoreError> {
        let key = repository.to_string();
        let name = name.to_ascii_lowercase();
        let shortcut = shortcut.map(ToString::to_string);
        let now = UnixMillis::now();
        let mut tx = self.begin().await?;
        if let Some(shortcut) = &shortcut {
            let own = sqlx::query_scalar!(
                r#"SELECT name AS "name!" FROM project_actions
                   WHERE repository_id = ?1 AND shortcut = ?2"#,
                key,
                shortcut,
            )
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(action) = own {
                return Err(ProjectActionRefusal::ShortcutTaken {
                    shortcut: shortcut.clone(),
                    action,
                }
                .into());
            }
            let others = visible
                .iter()
                .filter(|other| !other.eq_ignore_ascii_case(&name));
            claim_from_shared(&mut tx, &key, shortcut, others).await?;
        }
        sqlx::query!(
            "INSERT INTO shared_action_states (repository_id, name, shortcut, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (repository_id, name) DO UPDATE SET
                 shortcut = excluded.shortcut, updated_at = excluded.updated_at",
            key,
            name,
            shortcut,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        self.finish_shared_action(tx, repository, now).await
    }

    /// Record that the repository's actions changed, commit and tell the clients.
    async fn finish_shared_action(
        &self,
        mut tx: sqlx::Transaction<'static, sqlx::Sqlite>,
        repository: RepositoryId,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        let event = record_change(&mut tx, Change::ProjectActionsChanged(repository), now).await?;
        tx.commit().await?;
        self.publish_changes([event]);
        Ok(())
    }
}
