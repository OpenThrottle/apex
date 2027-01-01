//! Snapshots of a chat's repositories, taken at each turn start, and what a rewind adds
//! (`chat_turn_snapshots`, `chat_prompt_notes`, `chat_turns.kind`; migration 0053, OT plan
//! a2a61f62 decisions 16 to 19).
//!
//! The rows say which repositories a turn captured and where each stood; the commits themselves
//! live in the repositories under `refs/openthrottle/snapshots/<chat>/<turn>`. A rewind appends a
//! marker turn ([`ChatTurnKind::RewindMarker`]) instead of editing the transcript, and leaves a
//! one-time note for the agent's next prompt.

use ot_api::domain::{
    ChatId, ChatTurn, ChatTurnId, ChatTurnKind, CheckoutId, RepositoryId, UnixMillis,
};

use crate::chat_hub::KIND_TURN_ADDED;
use crate::chats::{get_turn_in, turn_event_in};
use crate::{Store, StoreError};

/// One repository captured at a turn start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnSnapshot {
    pub turn_id: ChatTurnId,
    pub chat_id: ChatId,
    /// The registered checkout at `path`; `None` for a submodule that is not registered.
    pub checkout_id: Option<CheckoutId>,
    pub repository_id: RepositoryId,
    /// The working tree's path.
    pub path: String,
    /// The full ref holding the snapshot commit.
    pub ref_name: String,
    pub commit_sha: String,
    /// `HEAD` when it was taken; `None` in a repository with no commits.
    pub head_sha: Option<String>,
    /// The branch; `None` for a detached `HEAD`.
    pub branch: Option<String>,
    pub created_at: UnixMillis,
    /// The ref holding the end-of-turn snapshot (migration 0054); `None` when none was taken.
    pub end_ref_name: Option<String>,
    /// The commit of the end-of-turn snapshot; set together with `end_ref_name`.
    pub end_commit_sha: Option<String>,
}

impl TurnSnapshot {
    /// Every ref this row keeps alive: the turn-start snapshot's and the end-of-turn one's.
    #[must_use]
    pub fn refs(&self) -> Vec<String> {
        let mut refs = vec![self.ref_name.clone()];
        refs.extend(self.end_ref_name.clone());
        refs
    }
}

struct Row {
    turn_id: String,
    chat_id: String,
    checkout_id: Option<String>,
    repository_id: String,
    path: String,
    ref_name: String,
    commit_sha: String,
    head_sha: Option<String>,
    branch: Option<String>,
    created_at: i64,
    end_ref_name: Option<String>,
    end_commit_sha: Option<String>,
}

impl TryFrom<Row> for TurnSnapshot {
    type Error = StoreError;

    fn try_from(row: Row) -> Result<Self, StoreError> {
        Ok(Self {
            turn_id: row.turn_id.parse().map_err(StoreError::corrupt)?,
            chat_id: row.chat_id.parse().map_err(StoreError::corrupt)?,
            checkout_id: row
                .checkout_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
            path: row.path,
            ref_name: row.ref_name,
            commit_sha: row.commit_sha,
            head_sha: row.head_sha,
            branch: row.branch,
            created_at: UnixMillis(row.created_at),
            end_ref_name: row.end_ref_name,
            end_commit_sha: row.end_commit_sha,
        })
    }
}

fn rows(rows: Vec<Row>) -> Result<Vec<TurnSnapshot>, StoreError> {
    rows.into_iter().map(TurnSnapshot::try_from).collect()
}

impl Store {
    /// Record the snapshots taken for a turn. A row for the same turn and path is replaced.
    pub async fn record_turn_snapshots(
        &self,
        snapshots: &[TurnSnapshot],
    ) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        for one in snapshots {
            let turn_id = one.turn_id.to_string();
            let chat_id = one.chat_id.to_string();
            let checkout_id = one.checkout_id.map(|id| id.to_string());
            let repository_id = one.repository_id.to_string();
            let created_at = one.created_at.0;
            sqlx::query!(
                "INSERT OR REPLACE INTO chat_turn_snapshots
                     (turn_id, chat_id, checkout_id, repository_id, path, ref_name, commit_sha,
                      head_sha, branch, created_at, end_ref_name, end_commit_sha)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                turn_id,
                chat_id,
                checkout_id,
                repository_id,
                one.path,
                one.ref_name,
                one.commit_sha,
                one.head_sha,
                one.branch,
                created_at,
                one.end_ref_name,
                one.end_commit_sha,
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Record the end-of-turn snapshot of a repository of `turn`: `(path, ref, commit)` per
    /// repository. A repository the turn has no start row for is ignored.
    pub async fn record_turn_end_snapshots(
        &self,
        turn: ChatTurnId,
        ends: &[(String, String, String)],
    ) -> Result<(), StoreError> {
        let turn = turn.to_string();
        let mut tx = self.begin().await?;
        for (path, ref_name, commit) in ends {
            sqlx::query!(
                "UPDATE chat_turn_snapshots SET end_ref_name = ?3, end_commit_sha = ?4
                 WHERE turn_id = ?1 AND path = ?2",
                turn,
                path,
                ref_name,
                commit,
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The snapshots taken for one turn, in the order they were recorded (a repository before the
    /// submodules inside it).
    pub async fn turn_snapshots(&self, turn: ChatTurnId) -> Result<Vec<TurnSnapshot>, StoreError> {
        let turn = turn.to_string();
        let found = sqlx::query_as!(
            Row,
            r#"SELECT turn_id AS "turn_id!", chat_id AS "chat_id!", checkout_id,
                      repository_id AS "repository_id!", path AS "path!", ref_name AS "ref_name!",
                      commit_sha AS "commit_sha!", head_sha, branch, created_at AS "created_at!",
                      end_ref_name, end_commit_sha
               FROM chat_turn_snapshots WHERE turn_id = ?1 ORDER BY rowid"#,
            turn,
        )
        .fetch_all(&self.pool)
        .await?;
        rows(found)
    }

    /// Every snapshot of a chat, newest first.
    pub async fn chat_snapshots(&self, chat: ChatId) -> Result<Vec<TurnSnapshot>, StoreError> {
        let chat = chat.to_string();
        let found = sqlx::query_as!(
            Row,
            r#"SELECT turn_id AS "turn_id!", chat_id AS "chat_id!", checkout_id,
                      repository_id AS "repository_id!", path AS "path!", ref_name AS "ref_name!",
                      commit_sha AS "commit_sha!", head_sha, branch, created_at AS "created_at!",
                      end_ref_name, end_commit_sha
               FROM chat_turn_snapshots WHERE chat_id = ?1
               ORDER BY created_at DESC, turn_id DESC, rowid"#,
            chat,
        )
        .fetch_all(&self.pool)
        .await?;
        rows(found)
    }

    /// Delete the rows of every turn beyond the newest `keep` turns that have snapshots in the
    /// chat, and return them so their refs can go too.
    pub async fn prune_turn_snapshots(
        &self,
        chat: ChatId,
        keep: usize,
    ) -> Result<Vec<TurnSnapshot>, StoreError> {
        let chat = chat.to_string();
        let keep = i64::try_from(keep).unwrap_or(i64::MAX);
        let mut tx = self.begin().await?;
        let stale = sqlx::query_as!(
            Row,
            r#"SELECT turn_id AS "turn_id!", chat_id AS "chat_id!", checkout_id,
                      repository_id AS "repository_id!", path AS "path!", ref_name AS "ref_name!",
                      commit_sha AS "commit_sha!", head_sha, branch, created_at AS "created_at!",
                      end_ref_name, end_commit_sha
               FROM chat_turn_snapshots
               WHERE chat_id = ?1 AND turn_id NOT IN (
                   SELECT turn_id FROM chat_turn_snapshots WHERE chat_id = ?1
                   GROUP BY turn_id ORDER BY MAX(created_at) DESC, turn_id DESC LIMIT ?2)
               ORDER BY rowid"#,
            chat,
            keep,
        )
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query!(
            "DELETE FROM chat_turn_snapshots
             WHERE chat_id = ?1 AND turn_id NOT IN (
                 SELECT turn_id FROM chat_turn_snapshots WHERE chat_id = ?1
                 GROUP BY turn_id ORDER BY MAX(created_at) DESC, turn_id DESC LIMIT ?2)",
            chat,
            keep,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        rows(stale)
    }

    /// Delete every snapshot row of a chat and return them, so their refs can be deleted.
    pub async fn take_chat_snapshots(&self, chat: ChatId) -> Result<Vec<TurnSnapshot>, StoreError> {
        let chat = chat.to_string();
        let mut tx = self.begin().await?;
        let found = sqlx::query_as!(
            Row,
            r#"SELECT turn_id AS "turn_id!", chat_id AS "chat_id!", checkout_id,
                      repository_id AS "repository_id!", path AS "path!", ref_name AS "ref_name!",
                      commit_sha AS "commit_sha!", head_sha, branch, created_at AS "created_at!",
                      end_ref_name, end_commit_sha
               FROM chat_turn_snapshots WHERE chat_id = ?1 ORDER BY rowid"#,
            chat,
        )
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query!("DELETE FROM chat_turn_snapshots WHERE chat_id = ?1", chat)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        rows(found)
    }

    /// The soft-deleted chats that still have snapshot rows.
    pub async fn deleted_chats_with_snapshots(&self) -> Result<Vec<ChatId>, StoreError> {
        let found = sqlx::query_scalar!(
            r#"SELECT DISTINCT s.chat_id AS "chat_id!"
               FROM chat_turn_snapshots s JOIN chats c ON c.id = s.chat_id
               WHERE c.deleted_at IS NOT NULL"#
        )
        .fetch_all(&self.pool)
        .await?;
        found
            .into_iter()
            .map(|id| id.parse().map_err(StoreError::corrupt))
            .collect()
    }

    /// Delete the rows whose working tree is `path` or inside it (a removed worktree and its
    /// submodules) and return them, so their refs can be deleted.
    pub async fn take_snapshots_under(&self, path: &str) -> Result<Vec<TurnSnapshot>, StoreError> {
        let inside = format!("{}/", path.trim_end_matches('/'));
        let mut tx = self.begin().await?;
        let found = sqlx::query_as!(
            Row,
            r#"SELECT turn_id AS "turn_id!", chat_id AS "chat_id!", checkout_id,
                      repository_id AS "repository_id!", path AS "path!", ref_name AS "ref_name!",
                      commit_sha AS "commit_sha!", head_sha, branch, created_at AS "created_at!",
                      end_ref_name, end_commit_sha
               FROM chat_turn_snapshots
               WHERE path = ?1 OR substr(path, 1, length(?2)) = ?2
               ORDER BY rowid"#,
            path,
            inside,
        )
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query!(
            "DELETE FROM chat_turn_snapshots WHERE path = ?1 OR substr(path, 1, length(?2)) = ?2",
            path,
            inside,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        rows(found)
    }

    /// Whether the chat has a queued or running turn.
    pub async fn chat_has_open_turn(&self, chat: ChatId) -> Result<bool, StoreError> {
        let chat = chat.to_string();
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM chat_turns
                              WHERE chat_id = ?1 AND status IN ('QUEUED', 'RUNNING'))
                   AS "open!: bool""#,
            chat,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Add the marker turn of a rewind (decision 17): a `COMPLETED` turn of kind
    /// [`ChatTurnKind::RewindMarker`] with no job, whose `prompt` is `text`, at the end of the
    /// chat. `id` is chosen by the caller so the snapshots taken just before the rewind can be
    /// recorded against it. The earlier turns are not touched. `note` is the one-time note the
    /// chat's next agent prompt starts with (it replaces one not yet used).
    pub async fn append_rewind_marker(
        &self,
        chat: ChatId,
        id: ChatTurnId,
        text: &str,
        note: &str,
    ) -> Result<ChatTurn, StoreError> {
        let chat_id = chat.to_string();
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let kind = ChatTurnKind::RewindMarker.as_str();
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO chat_turns (id, chat_id, seq, prompt, access, status, created_at,
                                     started_at, finished_at, kind)
             VALUES (?1, ?2,
                     (SELECT COALESCE(MAX(seq), 0) + 1 FROM chat_turns WHERE chat_id = ?2),
                     ?3, 'supervised', 'COMPLETED', ?4, ?4, ?4, ?5)",
            id,
            chat_id,
            text,
            now,
            kind,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| StoreError::or_missing(err, "chat"))?;
        sqlx::query!(
            "INSERT INTO chat_prompt_notes (chat_id, note, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (chat_id) DO UPDATE SET note = excluded.note,
                                                 created_at = excluded.created_at",
            chat_id,
            note,
            now,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE chats SET updated_at = ?2 WHERE id = ?1",
            chat_id,
            now
        )
        .execute(&mut *tx)
        .await?;
        let turn = get_turn_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        let event = turn_event_in(&self.secrets, &mut tx, KIND_TURN_ADDED, &turn).await?;
        tx.commit().await?;
        self.chat_hub.publish_event(event);
        self.publish_chat_changed(chat).await;
        Ok(turn)
    }

    /// Take the chat's one-time prompt note, if any: read and deleted together, so exactly one
    /// turn start gets it.
    pub async fn take_chat_prompt_note(&self, chat: ChatId) -> Result<Option<String>, StoreError> {
        let chat = chat.to_string();
        Ok(sqlx::query_scalar!(
            r#"DELETE FROM chat_prompt_notes WHERE chat_id = ?1 RETURNING note AS "note!""#,
            chat,
        )
        .fetch_optional(&self.pool)
        .await?)
    }
}
