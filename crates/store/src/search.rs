//! What the search index is built from: the `search_dirty` queue and each entity's indexed text.
//!
//! The triggers in migrations 0011 and 0040 mark an entity dirty in the same transaction as any write to its
//! text; the daemon's `search_index` job reads the marks here, fetches the text, indexes it (the
//! index tables belong to `ot-search`) and clears the mark.

use std::collections::HashMap;
use std::sync::Arc;

use ot_api::domain::SearchSource;
use tokio::sync::Notify;

use crate::{Store, StoreError};

/// A mark on an entity whose index entry is out of date. `version` says how many times it was
/// marked, so [`Store::clear_search_dirty`] only clears a mark nothing renewed meanwhile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirtyEntity {
    pub source: SearchSource,
    pub id: String,
    pub version: i64,
}

/// The text of one entity as the index stores it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchText {
    pub source: SearchSource,
    pub id: String,
    /// The plan the entity is, or belongs to. None for a note.
    pub plan_id: Option<String>,
    /// The entity itself, for a task.
    pub task_id: Option<String>,
    pub title: String,
    /// Everything but the title: summary, description, and for a task its `Plan: <title>` line;
    /// for a note its content and tags, for a chat the turns' prompts and reply text in order
    /// (the most recent [`CHAT_BODY_CHARS`] of them). Markdown, as written: `ot-search` turns it (and a note's
    /// title) into the plain text it indexes.
    pub body: String,
}

/// A chat is indexed by its title and the most recent this many characters of its turns' text
/// (prompts and reply text, oldest first). A long chat keeps its recent end: it is what the user
/// is likeliest to look for, and it bounds embedding time, which is what the cap is for.
const CHAT_BODY_CHARS: usize = 50_000;

/// A note's title is its first line, cut to this many characters.
const NOTE_TITLE_CHARS: usize = 80;

/// Non-blank parts, trimmed, joined by blank lines.
fn join(parts: &[Option<&str>]) -> String {
    parts
        .iter()
        .flatten()
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The last `max` characters of `parts` joined by blank lines (cut at a character boundary, so
/// the first part kept may be a tail).
fn tail_chars(parts: &[String], max: usize) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut left = max;
    for part in parts.iter().rev() {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let count = part.chars().count();
        if count <= left {
            kept.push(part);
            // Two characters for the blank line between parts.
            left = left.saturating_sub(count + 2);
        } else {
            let skip = count - left;
            let start = part
                .char_indices()
                .nth(skip)
                .map_or(part.len(), |(at, _)| at);
            kept.push(&part[start..]);
            break;
        }
        if left == 0 {
            break;
        }
    }
    kept.reverse();
    kept.join("\n\n")
}

fn note_title(content: &str) -> String {
    let line = content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if line.chars().count() <= NOTE_TITLE_CHARS {
        return line.to_owned();
    }
    let cut: String = line.chars().take(NOTE_TITLE_CHARS).collect();
    format!("{}…", cut.trim_end())
}

impl Store {
    /// A wake-up for each write that changed text the search indexes. Level-triggered: wakes
    /// coalesce, and one made while nobody waits is kept for the next wait. The writes themselves
    /// mark the entities dirty (triggers); this only says "look".
    #[must_use]
    pub fn search_wake(&self) -> Arc<Notify> {
        Arc::clone(&self.search_wake)
    }

    pub(crate) fn wake_search(&self) {
        self.search_wake.notify_one();
    }

    /// How many entities await indexing.
    pub async fn search_dirty_count(&self) -> Result<i64, StoreError> {
        Ok(
            sqlx::query_scalar!(r#"SELECT count(*) AS "n!: i64" FROM search_dirty"#)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Up to `limit` marked entities.
    pub async fn search_dirty_batch(&self, limit: i64) -> Result<Vec<DirtyEntity>, StoreError> {
        sqlx::query!(
            r#"SELECT kind AS "kind!", id AS "id!", version AS "version!"
               FROM search_dirty ORDER BY kind, id LIMIT ?1"#,
            limit,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(DirtyEntity {
                source: row.kind.parse().map_err(StoreError::corrupt)?,
                id: row.id,
                version: row.version,
            })
        })
        .collect()
    }

    /// Clear a mark, unless the entity was marked again since `entity` was read.
    pub async fn clear_search_dirty(&self, entity: &DirtyEntity) -> Result<(), StoreError> {
        let kind = entity.source.as_str();
        sqlx::query!(
            "DELETE FROM search_dirty WHERE kind = ?1 AND id = ?2 AND version = ?3",
            kind,
            entity.id,
            entity.version,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Mark entities dirty, as a write to them would.
    pub async fn mark_search_dirty(
        &self,
        entities: &[(SearchSource, String)],
    ) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        for (source, id) in entities {
            let kind = source.as_str();
            sqlx::query!(
                "INSERT INTO search_dirty (kind, id) VALUES (?1, ?2)
                 ON CONFLICT (kind, id) DO UPDATE SET version = version + 1",
                kind,
                id,
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The ids of every entity of `source`.
    pub async fn search_entity_ids(&self, source: SearchSource) -> Result<Vec<String>, StoreError> {
        Ok(match source {
            SearchSource::Plan => {
                sqlx::query_scalar!(r#"SELECT id AS "id!" FROM plans"#)
                    .fetch_all(&self.pool)
                    .await?
            }
            SearchSource::Task => {
                sqlx::query_scalar!(r#"SELECT id AS "id!" FROM tasks"#)
                    .fetch_all(&self.pool)
                    .await?
            }
            SearchSource::Note => {
                sqlx::query_scalar!(r#"SELECT id AS "id!" FROM notes"#)
                    .fetch_all(&self.pool)
                    .await?
            }
            // A soft-deleted or archived chat is not indexed, so a backfill drops it from the index too.
            SearchSource::Chat => {
                sqlx::query_scalar!(
                    r#"SELECT id AS "id!" FROM chats
                       WHERE deleted_at IS NULL AND archived_at IS NULL"#
                )
                .fetch_all(&self.pool)
                .await?
            }
        })
    }

    /// The text the index holds for an entity, or None when it no longer exists.
    pub async fn search_text(
        &self,
        source: SearchSource,
        id: &str,
    ) -> Result<Option<SearchText>, StoreError> {
        Ok(match source {
            SearchSource::Plan => sqlx::query!(
                "SELECT title, summary, description FROM plans WHERE id = ?1",
                id,
            )
            .fetch_optional(&self.pool)
            .await?
            .map(|row| SearchText {
                source,
                id: id.to_owned(),
                plan_id: Some(id.to_owned()),
                task_id: None,
                title: row.title,
                body: join(&[row.summary.as_deref(), row.description.as_deref()]),
            }),
            SearchSource::Task => sqlx::query!(
                "SELECT t.title, t.summary, t.description, t.plan_id, p.title AS plan_title
                 FROM tasks t JOIN plans p ON p.id = t.plan_id WHERE t.id = ?1",
                id,
            )
            .fetch_optional(&self.pool)
            .await?
            .map(|row| SearchText {
                source,
                id: id.to_owned(),
                plan_id: Some(row.plan_id),
                task_id: Some(id.to_owned()),
                title: row.title,
                body: join(&[
                    row.summary.as_deref(),
                    row.description.as_deref(),
                    Some(&format!("Plan: {}", row.plan_title)),
                ]),
            }),
            SearchSource::Note => sqlx::query!(
                r#"SELECT n.content,
                          (SELECT group_concat(tag, ' ') FROM
                               (SELECT tag FROM note_tags WHERE note_id = n.id ORDER BY tag))
                              AS "tags: String"
                   FROM notes n WHERE n.id = ?1"#,
                id,
            )
            .fetch_optional(&self.pool)
            .await?
            .map(|row| {
                let tags = row.tags.map(|tags| format!("Tags: {tags}"));
                SearchText {
                    source,
                    id: id.to_owned(),
                    plan_id: None,
                    task_id: None,
                    title: note_title(&row.content),
                    body: join(&[Some(&row.content), tags.as_deref()]),
                }
            }),
            SearchSource::Chat => self.chat_search_text(id).await?,
        })
    }

    /// A chat's indexed text: its title, and its turns' prompts and reply text (the `text` events
    /// of each turn) in order, cut to the most recent [`CHAT_BODY_CHARS`]. None when the chat
    /// does not exist, is soft-deleted or is archived. Settled chats are indexed.
    async fn chat_search_text(&self, id: &str) -> Result<Option<SearchText>, StoreError> {
        let Some(chat) = sqlx::query!(
            "SELECT title FROM chats WHERE id = ?1 AND deleted_at IS NULL AND archived_at IS NULL",
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let turns = sqlx::query!(
            "SELECT id, prompt FROM chat_turns WHERE chat_id = ?1 ORDER BY seq",
            id,
        )
        .fetch_all(&self.pool)
        .await?;
        let replies = sqlx::query!(
            r#"SELECT turn_id AS "turn_id!", json_extract(payload, '$.text') AS "text: String"
               FROM chat_events
               WHERE chat_id = ?1 AND kind = 'text' AND turn_id IS NOT NULL
               ORDER BY id"#,
            id,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut by_turn: HashMap<String, Vec<String>> = HashMap::new();
        for reply in replies {
            if let Some(text) = reply.text {
                by_turn.entry(reply.turn_id).or_default().push(text);
            }
        }
        let mut parts = Vec::new();
        for turn in turns {
            parts.push(turn.prompt);
            parts.extend(by_turn.remove(&turn.id).unwrap_or_default());
        }
        Ok(Some(SearchText {
            source: SearchSource::Chat,
            id: id.to_owned(),
            plan_id: None,
            task_id: None,
            title: chat.title,
            body: tail_chars(&parts, CHAT_BODY_CHARS),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_title_is_its_first_line_cut_to_length() {
        assert_eq!(note_title("\n\n  hello  \nworld"), "hello");
        let long = "x".repeat(200);
        let title = note_title(&long);
        assert_eq!(title.chars().count(), NOTE_TITLE_CHARS + 1);
        assert!(title.ends_with('…'));
    }

    #[test]
    fn a_long_body_keeps_its_recent_end() {
        let parts = ["first".to_owned(), "second".to_owned(), "third".to_owned()];
        assert_eq!(tail_chars(&parts, 1000), "first\n\nsecond\n\nthird");
        assert_eq!(tail_chars(&parts, 13), "second\n\nthird");
        assert_eq!(tail_chars(&parts, 3), "ird");
        let wide = ["éé日本".to_owned()];
        assert_eq!(tail_chars(&wide, 3), "é日本");
    }

    #[test]
    fn parts_are_joined_without_blanks() {
        assert_eq!(join(&[Some(" a "), None, Some("  "), Some("b")]), "a\n\nb");
    }
}
