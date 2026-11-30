//! The `notes` and `note_tags` tables.

use std::collections::BTreeSet;

use ot_api::domain::{NewNote, Note, NoteId, NotePatch, UnixMillis};
use sqlx::SqliteConnection;

use crate::{Store, StoreError};

/// A `notes` row with its tags as a JSON array, before the domain types check it.
struct NoteRow {
    id: String,
    content: String,
    author: Option<String>,
    tags_json: String,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<NoteRow> for Note {
    type Error = StoreError;

    fn try_from(row: NoteRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            content: row.content,
            author: row.author,
            tags: serde_json::from_str(&row.tags_json).map_err(StoreError::corrupt)?,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

/// Trimmed, non-blank, unique, sorted.
fn clean_tags(tags: Vec<String>) -> BTreeSet<String> {
    tags.into_iter()
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| !tag.is_empty())
        .collect()
}

async fn get_note_in(conn: &mut SqliteConnection, id: &str) -> Result<Option<Note>, StoreError> {
    sqlx::query_as!(
        NoteRow,
        r#"SELECT n.id, n.content, n.author, n.created_at, n.updated_at,
                  (SELECT json_group_array(tag) FROM
                       (SELECT tag FROM note_tags WHERE note_id = n.id ORDER BY tag))
                      AS "tags_json!: String"
           FROM notes n WHERE n.id = ?1"#,
        id,
    )
    .fetch_optional(conn)
    .await?
    .map(Note::try_from)
    .transpose()
}

async fn replace_tags(
    conn: &mut SqliteConnection,
    id: &str,
    tags: &BTreeSet<String>,
) -> Result<(), StoreError> {
    sqlx::query!("DELETE FROM note_tags WHERE note_id = ?1", id)
        .execute(&mut *conn)
        .await?;
    for tag in tags {
        sqlx::query!(
            "INSERT INTO note_tags (note_id, tag) VALUES (?1, ?2)",
            id,
            tag
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

impl Store {
    pub async fn create_note(&self, new: NewNote) -> Result<Note, StoreError> {
        let id = new.id.unwrap_or_else(NoteId::new_v7).to_string();
        let now = UnixMillis::now().0;
        let tags = clean_tags(new.tags);
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO notes (id, content, author, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            id,
            new.content,
            new.author,
            now,
        )
        .execute(&mut *tx)
        .await?;
        replace_tags(&mut tx, &id, &tags).await?;
        let note = get_note_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("note"))?;
        tx.commit().await?;
        self.wake_search();
        Ok(note)
    }

    pub async fn get_note(&self, id: NoteId) -> Result<Option<Note>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        get_note_in(&mut conn, &id.to_string()).await
    }

    /// Notes, newest first; with `tag`, only those carrying it.
    pub async fn list_notes(&self, tag: Option<&str>) -> Result<Vec<Note>, StoreError> {
        sqlx::query_as!(
            NoteRow,
            r#"SELECT n.id, n.content, n.author, n.created_at, n.updated_at,
                      (SELECT json_group_array(tag) FROM
                           (SELECT tag FROM note_tags WHERE note_id = n.id ORDER BY tag))
                          AS "tags_json!: String"
               FROM notes n
               WHERE ?1 IS NULL
                  OR EXISTS (SELECT 1 FROM note_tags t WHERE t.note_id = n.id AND t.tag = ?1)
               ORDER BY n.created_at DESC, n.id DESC"#,
            tag,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(Note::try_from)
        .collect()
    }

    pub async fn update_note(&self, id: NoteId, patch: NotePatch) -> Result<Note, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let (set_author, author) = patch.author.into_parts();
        let tags = patch.tags.map(clean_tags);
        let mut tx = self.begin().await?;
        let done = sqlx::query!(
            "UPDATE notes SET
                 content = coalesce(?2, content),
                 author = CASE WHEN ?3 THEN ?4 ELSE author END,
                 updated_at = ?5
             WHERE id = ?1",
            id,
            patch.content,
            set_author,
            author,
            now,
        )
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("note"));
        }
        if let Some(tags) = tags {
            replace_tags(&mut tx, &id, &tags).await?;
        }
        let note = get_note_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("note"))?;
        tx.commit().await?;
        self.wake_search();
        Ok(note)
    }

    pub async fn delete_note(&self, id: NoteId) -> Result<(), StoreError> {
        let id = id.to_string();
        let done = sqlx::query!("DELETE FROM notes WHERE id = ?1", id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("note"));
        }
        self.wake_search();
        Ok(())
    }
}
