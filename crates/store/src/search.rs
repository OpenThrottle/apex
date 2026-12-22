//! What the search index is built from: the `search_dirty` queue and each entity's indexed text.
//!
//! The triggers in migrations 0011, 0040 and 0087 mark an entity dirty in the same transaction as any write to its
//! text; the daemon's `search_index` job reads the marks here, fetches the text, indexes it (the
//! index tables belong to `ot-search`) and clears the mark.

use std::collections::HashMap;
use std::sync::Arc;

use ot_api::domain::{SearchSource, VISUAL_TITLE_MAX};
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
    /// The plan the entity is, or belongs to. None for a note, a chat or a context item.
    pub plan_id: Option<String>,
    /// The entity itself, for a task.
    pub task_id: Option<String>,
    /// The project a context item belongs to.
    pub project_id: Option<String>,
    pub title: String,
    /// Everything but the title: summary, description, and for a task its `Plan: <title>` line;
    /// for a note its content and tags, for a chat the turns' prompts and reply text in order
    /// (the most recent [`CHAT_BODY_CHARS`] of them, in sections split by [`SECTION_BREAK`]) and a
    /// last section of its branches, pull requests and projects; for a
    /// context item its body, URL snapshot, thread summary or file path. Markdown, as written:
    /// `ot-search` turns it (and a note's title) into the plain text it indexes.
    pub body: String,
    /// An archived chat: indexed, and left out of a search that does not ask for archived ones.
    pub archived: bool,
}

/// A chat is indexed by its title and the most recent this many characters of its turns' text
/// (prompts and reply text, oldest first). A long chat keeps its recent end: it is what the user
/// is likeliest to look for, and it bounds embedding time, which is what the cap is for.
const CHAT_BODY_CHARS: usize = 50_000;

/// A chat's turns are grouped, oldest first, into sections of about this many characters, and the
/// sections are joined by [`SECTION_BREAK`], which `ot-search` never chunks across. Grouping from
/// the first turn, and keeping only whole sections, keeps every section but the newest the same
/// text as a chat grows, so only the newest is embedded again (plan f7745a8b). A little under
/// `ot_search::CHUNK_CHARS`, so a section is usually one chunk.
const CHAT_SECTION_CHARS: usize = 1_800;

/// `ot_search::SECTION_BREAK`: a boundary no chunk spans (`ot-search` is not a dependency of the
/// store, so the character is repeated here).
const SECTION_BREAK: char = '\u{0C}';

/// A note's title is its first line, cut to this many characters.
const NOTE_TITLE_CHARS: usize = 80;

/// Non-blank parts, trimmed, joined by blank lines.
/// The text a person sees in `html`: tags, comments, and the contents of `script` and `style`
/// and `head` dropped, the common entities decoded, whitespace collapsed.
pub(crate) fn html_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        out.push(' ');
        rest = &rest[open..];
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.find("-->").map_or("", |end| &after[end + 3..]);
            continue;
        }
        let name: String = rest[1..]
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        let tag_end = rest.find('>').map_or(rest.len(), |end| end + 1);
        rest = &rest[tag_end..];
        if matches!(name.as_str(), "script" | "style" | "head") {
            let close = format!("</{name}");
            let lower = rest.to_ascii_lowercase();
            rest = lower
                .find(&close)
                .map_or("", |at| &rest[at..])
                .split_once('>')
                .map_or("", |(_, tail)| tail);
        }
    }
    out.push_str(rest);
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A name for a visual with none of its own: its `<title>`, else its first heading, else
/// "Visual"; at most [`VISUAL_TITLE_MAX`] characters.
pub(crate) fn html_title(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let inner = |tag: &str| -> Option<String> {
        let start = lower.find(&format!("<{tag}"))?;
        let from = start + lower[start..].find('>')? + 1;
        let end = from + lower[from..].find(&format!("</{tag}"))?;
        Some(html_text(&html[from..end])).filter(|text| !text.is_empty())
    };
    let title = ["title", "h1", "h2", "h3"]
        .into_iter()
        .find_map(inner)
        .unwrap_or_else(|| "Visual".to_owned());
    title.chars().take(VISUAL_TITLE_MAX).collect()
}

fn join(parts: &[Option<&str>]) -> String {
    parts
        .iter()
        .flatten()
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// A chat's turn texts grouped into sections (see [`CHAT_SECTION_CHARS`]), the most recent whole
/// sections that fit in `max` characters kept, joined by [`SECTION_BREAK`]. When even the newest
/// section is longer than `max`, its tail is kept instead.
fn chat_sections(turns: &[String], max: usize) -> String {
    let mut sections: Vec<Vec<&str>> = Vec::new();
    let mut size = 0;
    for turn in turns
        .iter()
        .map(|turn| turn.trim())
        .filter(|turn| !turn.is_empty())
    {
        let count = turn.chars().count();
        match sections.last_mut() {
            Some(section) if size + 2 + count <= CHAT_SECTION_CHARS => {
                section.push(turn);
                size += 2 + count;
            }
            _ => {
                sections.push(vec![turn]);
                size = count;
            }
        }
    }
    let joined: Vec<String> = sections.iter().map(|parts| parts.join("\n\n")).collect();
    let mut kept: Vec<&str> = Vec::new();
    let mut left = max;
    for section in joined.iter().rev() {
        let count = section.chars().count() + usize::from(!kept.is_empty());
        if count > left {
            if kept.is_empty() {
                return tail_chars(std::slice::from_ref(section), max);
            }
            break;
        }
        kept.push(section);
        left -= count;
    }
    kept.reverse();
    kept.join(&SECTION_BREAK.to_string())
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
            // A soft-deleted chat is not indexed, so a backfill drops it from the index too. An
            // archived one is, with its state, so it can be found when asked for (OT plan 01a29ab9).
            SearchSource::Chat => {
                sqlx::query_scalar!(
                    r#"SELECT id AS "id!" FROM chats
                       WHERE deleted_at IS NULL AND native_subagent = 0"#
                )
                .fetch_all(&self.pool)
                .await?
            }
            SearchSource::Context => {
                sqlx::query_scalar!(
                    r#"SELECT id AS "id!" FROM project_context_items
                       WHERE project_id IS NOT NULL"#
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
                project_id: None,
                title: row.title,
                body: join(&[row.summary.as_deref(), row.description.as_deref()]),
                archived: false,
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
                project_id: None,
                title: row.title,
                body: join(&[
                    row.summary.as_deref(),
                    row.description.as_deref(),
                    Some(&format!("Plan: {}", row.plan_title)),
                ]),
                archived: false,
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
                    project_id: None,
                    title: note_title(&row.content),
                    body: join(&[Some(&row.content), tags.as_deref()]),
                    archived: false,
                }
            }),
            SearchSource::Chat => self.chat_search_text(id).await?,
            // Each source fills only its own columns. A path is a code span, so that Markdown
            // keeps it as it is; a visual is its HTML's visible text, not its markup. A plan's
            // own item is left out of the index, and so out of the project's search results.
            SearchSource::Context => sqlx::query!(
                "SELECT i.project_id, i.title, i.body, i.snapshot, i.summary, i.path,
                        v.html AS visual_html
                 FROM project_context_items i
                 LEFT JOIN visuals v ON v.id = i.visual_id
                 WHERE i.id = ?1 AND i.project_id IS NOT NULL",
                id,
            )
            .fetch_optional(&self.pool)
            .await?
            .map(|row| {
                let path = row.path.map(|path| format!("`{path}`"));
                let visual = row.visual_html.as_deref().map(html_text);
                SearchText {
                    source,
                    id: id.to_owned(),
                    plan_id: None,
                    task_id: None,
                    project_id: row.project_id,
                    title: row.title,
                    body: join(&[
                        row.body.as_deref(),
                        row.snapshot.as_deref(),
                        row.summary.as_deref(),
                        path.as_deref(),
                        visual.as_deref(),
                    ]),
                    archived: false,
                }
            }),
        })
    }

    /// A chat's indexed text: its title, and its turns' prompts and reply text (the `text` events
    /// of each turn) in order, cut to the most recent [`CHAT_BODY_CHARS`], then a section with its
    /// branches, pull requests and projects ([`Store::chat_find_fields`]). None when the chat
    /// does not exist or is soft-deleted. Settled and archived chats are indexed, an archived one
    /// marked [`SearchText::archived`].
    async fn chat_search_text(&self, id: &str) -> Result<Option<SearchText>, StoreError> {
        let Some(chat) = sqlx::query!(
            r#"SELECT title, archived_at IS NOT NULL AS "archived!: bool" FROM chats
               WHERE id = ?1 AND deleted_at IS NULL"#,
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let turns = sqlx::query!(
            "SELECT id, prompt FROM chat_turns
             WHERE chat_id = ?1 AND rewound_by IS NULL ORDER BY seq",
            id,
        )
        .fetch_all(&self.pool)
        .await?;
        let replies = sqlx::query!(
            r#"SELECT turn_id AS "turn_id!", json_extract(payload, '$.text') AS "text: String"
               FROM chat_events
               WHERE chat_id = ?1 AND kind IN ('text', 'steered') AND turn_id IS NOT NULL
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
            let mut text = vec![turn.prompt];
            text.extend(by_turn.remove(&turn.id).unwrap_or_default());
            parts.push(join(
                &text
                    .iter()
                    .map(|part| Some(part.as_str()))
                    .collect::<Vec<_>>(),
            ));
        }
        let mut body = chat_sections(&parts, CHAT_BODY_CHARS);
        // The branches, pull requests and projects come last, in a section of their own, so a
        // new one changes no section of the turns (and their embeddings), and a hit's snippet
        // without a matching chunk still opens with the conversation.
        let fields = self
            .chat_find_fields(&[id.to_owned()])
            .await?
            .remove(id)
            .and_then(|fields| fields.search_text());
        if let Some(fields) = fields {
            if !body.is_empty() {
                body.push(SECTION_BREAK);
            }
            body.push_str(&fields);
        }
        Ok(Some(SearchText {
            source: SearchSource::Chat,
            id: id.to_owned(),
            plan_id: None,
            task_id: None,
            project_id: None,
            title: chat.title,
            body,
            archived: chat.archived,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_sections_stay_the_same_text_as_turns_are_added_and_old_ones_drop() {
        let turn = |n: usize| format!("turn {n} {}", "x".repeat(700));
        let turns: Vec<String> = (0..10).map(turn).collect();
        let before = chat_sections(&turns, 5_000);
        let mut grown = turns.clone();
        grown.push(turn(10));
        let after = chat_sections(&grown, 5_000);
        let before: Vec<&str> = before.split(SECTION_BREAK).collect();
        let after: Vec<&str> = after.split(SECTION_BREAK).collect();
        // Two 700-character turns fit a section: the old whole sections are unchanged and only the
        // newest one is new.
        assert!(
            before
                .iter()
                .all(|section| section.chars().count() <= CHAT_SECTION_CHARS)
        );
        let unchanged = after
            .iter()
            .filter(|section| before.contains(section))
            .count();
        assert!(unchanged >= after.len() - 1, "{before:?} → {after:?}");
        assert!(after.last().is_some_and(|last| last.contains("turn 10")));
        assert!(after.concat().chars().count() <= 5_000);
    }

    #[test]
    fn a_newest_section_longer_than_the_cap_keeps_its_tail() {
        let turns = vec!["old".to_owned(), format!("HEAD{}TAIL", "y".repeat(100))];
        let body = chat_sections(&turns, 50);
        assert_eq!(body.chars().count(), 50);
        assert!(body.ends_with("TAIL"));
    }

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
