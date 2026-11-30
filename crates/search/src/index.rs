//! The search tables and the hybrid query.
//!
//! These statements use runtime `sqlx::query`, not the compile-checked macros: the macros check
//! against a schema opened without sqlite-vec loaded, so they cannot see `vec0` tables. The tables
//! are created here, idempotently, rather than in a migration for the same reason.
//!
//! * `search_entity`: one row per plan, task or note: its title and body, and whether its chunks
//!   are embedded.
//! * `search_entity_fts`: FTS5 over the entity's title and body (external content), the lexical half.
//! * `search_chunk`: the pieces of an entity that are embedded.
//! * `search_chunk_vec`: sqlite-vec `vec0`, one cosine-distance vector per chunk, the vector half.

use std::collections::HashMap;

use ot_api::domain::SearchSource;
use sqlx::{Row, SqlitePool};

use crate::DIMS;
use crate::hybrid::{self, CANDIDATES};

/// How many chunk neighbours the vector half takes when a source filter is on. The filter applies
/// after the scan (sqlite-vec has no pre-filter on a joined table), so it asks for more to keep
/// [`CANDIDATES`] entities of the wanted kinds.
const FILTERED_NEIGHBOURS: usize = 1_000;

/// A snippet is cut to this many characters.
const SNIPPET_CHARS: usize = 240;

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("expected a {DIMS}-dimension vector, got {0}")]
    Dims(usize),
    #[error("corrupt index row: {0}")]
    Corrupt(String),
}

/// An entity to index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entity {
    pub source: SearchSource,
    pub id: String,
    /// The plan the entity is, or belongs to.
    pub plan_id: Option<String>,
    /// The entity itself, for a task.
    pub task_id: Option<String>,
    pub title: String,
    /// Everything but the title.
    pub body: String,
}

impl Entity {
    /// The text that is chunked and embedded: the title, then the body.
    #[must_use]
    pub fn embedding_text(&self) -> String {
        format!("{}\n\n{}", self.title, self.body).trim().to_owned()
    }
}

/// One embedded piece of an entity.
#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub text: String,
    pub vector: Vec<f32>,
}

/// What the index holds for an entity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Indexed {
    pub entity: Entity,
    /// Whether its chunks are in the vector table; false when it was indexed without the model.
    pub embedded: bool,
}

/// One result.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub source: SearchSource,
    pub id: String,
    pub plan_id: Option<String>,
    pub task_id: Option<String>,
    pub title: String,
    /// The best-matching chunk, else the start of the body; cut to a few hundred characters.
    pub snippet: String,
    /// The fused score: the sum of `1 / (60 + rank)` over the rankings that found it.
    pub fused: f64,
    /// Cosine similarity of the entity's best chunk to the query, when the vector ranking found it.
    pub similarity: Option<f64>,
    /// Rank in the full-text ranking, from 1.
    pub text_rank: Option<usize>,
    /// Rank in the vector ranking (entities by their best chunk), from 1.
    pub vector_rank: Option<usize>,
}

/// The search index over a pool that has sqlite-vec loaded (any pool from `ot_store::open_pool`).
#[derive(Clone, Debug)]
pub struct Index {
    pool: SqlitePool,
}

fn vector_bytes(vector: &[f32]) -> Result<Vec<u8>, IndexError> {
    if vector.len() != DIMS {
        return Err(IndexError::Dims(vector.len()));
    }
    Ok(vector.iter().flat_map(|v| v.to_le_bytes()).collect())
}

fn source_of(name: &str) -> Result<SearchSource, IndexError> {
    name.parse()
        .map_err(|_| IndexError::Corrupt(format!("source {name:?}")))
}

/// `text` cut to [`SNIPPET_CHARS`] characters, at a word where it can be.
fn snippet(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= SNIPPET_CHARS {
        return text.to_owned();
    }
    let cut: String = text.chars().take(SNIPPET_CHARS).collect();
    let cut = cut
        .rsplit_once(char::is_whitespace)
        .map_or(&*cut, |(head, _)| head);
    format!("{}…", cut.trim_end())
}

/// A source filter as the JSON array the queries bind; None means every source.
fn source_filter(sources: &[SearchSource]) -> Option<String> {
    (!sources.is_empty()).then(|| {
        let names: Vec<&str> = sources.iter().map(|source| source.as_str()).collect();
        serde_json::to_string(&names).unwrap_or_default()
    })
}

/// Remove an entity's rows, if it has any, on `conn`.
async fn remove_in(
    conn: &mut sqlx::SqliteConnection,
    source: SearchSource,
    id: &str,
) -> Result<bool, IndexError> {
    let row =
        sqlx::query("SELECT rowid, title, body FROM search_entity WHERE source = ?1 AND id = ?2")
            .bind(source.as_str())
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let rowid: i64 = row.try_get("rowid")?;
    let chunks: Vec<i64> = sqlx::query_scalar("SELECT rowid FROM search_chunk WHERE entity = ?1")
        .bind(rowid)
        .fetch_all(&mut *conn)
        .await?;
    for chunk in chunks {
        sqlx::query("DELETE FROM search_chunk_vec WHERE rowid = ?1")
            .bind(chunk)
            .execute(&mut *conn)
            .await?;
    }
    sqlx::query("DELETE FROM search_chunk WHERE entity = ?1")
        .bind(rowid)
        .execute(&mut *conn)
        .await?;
    // An external-content FTS5 table is told what to remove by its old values.
    sqlx::query(
        "INSERT INTO search_entity_fts (search_entity_fts, rowid, title, body)
         VALUES ('delete', ?1, ?2, ?3)",
    )
    .bind(rowid)
    .bind(row.try_get::<String, _>("title")?)
    .bind(row.try_get::<String, _>("body")?)
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM search_entity WHERE rowid = ?1")
        .bind(rowid)
        .execute(&mut *conn)
        .await?;
    Ok(true)
}

impl Index {
    /// Create the tables if they are missing.
    pub async fn open(pool: SqlitePool) -> Result<Self, IndexError> {
        for statement in [
            "CREATE TABLE IF NOT EXISTS search_entity (
                 rowid    INTEGER PRIMARY KEY,
                 source   TEXT    NOT NULL,
                 id       TEXT    NOT NULL,
                 plan_id  TEXT,
                 task_id  TEXT,
                 title    TEXT    NOT NULL,
                 body     TEXT    NOT NULL,
                 embedded INTEGER NOT NULL DEFAULT 0,
                 UNIQUE (source, id)
             ) STRICT",
            "CREATE VIRTUAL TABLE IF NOT EXISTS search_entity_fts USING fts5(
                 title, body, content = 'search_entity', content_rowid = 'rowid',
                 tokenize = 'porter unicode61')",
            "CREATE TABLE IF NOT EXISTS search_chunk (
                 rowid   INTEGER PRIMARY KEY,
                 entity  INTEGER NOT NULL,
                 ord     INTEGER NOT NULL,
                 content TEXT    NOT NULL
             ) STRICT",
            "CREATE INDEX IF NOT EXISTS search_chunk_by_entity ON search_chunk (entity, ord)",
            "CREATE VIRTUAL TABLE IF NOT EXISTS search_chunk_vec USING vec0(
                 embedding float[768] distance_metric=cosine)",
        ] {
            sqlx::query(statement).execute(&pool).await?;
        }
        Ok(Self { pool })
    }

    /// Add or replace an entity, in one transaction. `chunks` are its embedded pieces; None indexes
    /// the text for full-text search only (the model was not available) and marks the entity not
    /// embedded, so a later pass can embed it.
    pub async fn upsert(
        &self,
        entity: &Entity,
        chunks: Option<&[Chunk]>,
    ) -> Result<(), IndexError> {
        let vectors = chunks
            .unwrap_or_default()
            .iter()
            .map(|chunk| vector_bytes(&chunk.vector))
            .collect::<Result<Vec<_>, _>>()?;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        remove_in(&mut tx, entity.source, &entity.id).await?;
        let rowid: i64 = sqlx::query_scalar(
            "INSERT INTO search_entity (source, id, plan_id, task_id, title, body, embedded)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) RETURNING rowid",
        )
        .bind(entity.source.as_str())
        .bind(&entity.id)
        .bind(&entity.plan_id)
        .bind(&entity.task_id)
        .bind(&entity.title)
        .bind(&entity.body)
        .bind(i64::from(chunks.is_some()))
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO search_entity_fts (rowid, title, body) VALUES (?1, ?2, ?3)")
            .bind(rowid)
            .bind(&entity.title)
            .bind(&entity.body)
            .execute(&mut *tx)
            .await?;
        for (ord, (chunk, bytes)) in chunks.unwrap_or_default().iter().zip(vectors).enumerate() {
            let chunk_rowid: i64 = sqlx::query_scalar(
                "INSERT INTO search_chunk (entity, ord, content) VALUES (?1, ?2, ?3) RETURNING rowid",
            )
            .bind(rowid)
            .bind(i64::try_from(ord).unwrap_or(i64::MAX))
            .bind(&chunk.text)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query("INSERT INTO search_chunk_vec (rowid, embedding) VALUES (?1, ?2)")
                .bind(chunk_rowid)
                .bind(bytes)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Remove an entity, its chunks and its vectors. Returns whether it was indexed.
    pub async fn remove(&self, source: SearchSource, id: &str) -> Result<bool, IndexError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let removed = remove_in(&mut tx, source, id).await?;
        tx.commit().await?;
        Ok(removed)
    }

    /// What the index holds for an entity.
    pub async fn get(&self, source: SearchSource, id: &str) -> Result<Option<Indexed>, IndexError> {
        let row = sqlx::query(
            "SELECT plan_id, task_id, title, body, embedded FROM search_entity
             WHERE source = ?1 AND id = ?2",
        )
        .bind(source.as_str())
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(Indexed {
                entity: Entity {
                    source,
                    id: id.to_owned(),
                    plan_id: row.try_get("plan_id")?,
                    task_id: row.try_get("task_id")?,
                    title: row.try_get("title")?,
                    body: row.try_get("body")?,
                },
                embedded: row.try_get::<i64, _>("embedded")? != 0,
            })
        })
        .transpose()
    }

    /// Every indexed id of `source`, with whether the entity is embedded.
    pub async fn indexed(&self, source: SearchSource) -> Result<Vec<(String, bool)>, IndexError> {
        let rows = sqlx::query("SELECT id, embedded FROM search_entity WHERE source = ?1")
            .bind(source.as_str())
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| Ok((row.try_get("id")?, row.try_get::<i64, _>("embedded")? != 0)))
            .collect()
    }

    /// The `limit` best entities for `text`, restricted to `sources` (empty means all).
    ///
    /// With `vector`, the embedding of `text`, v1's hybrid: the vector half is the nearest 100
    /// chunks mapped to entities, the lexical half the best 100 entities by BM25 (title weighted
    /// 5:1) for the query's words ANDed; they are fused per entity. Without it, only the lexical
    /// half.
    pub async fn search(
        &self,
        text: &str,
        vector: Option<&[f32]>,
        sources: &[SearchSource],
        limit: usize,
    ) -> Result<Vec<Hit>, IndexError> {
        let filter = source_filter(sources);
        // (entity rowid, best chunk rowid, distance), nearest first, one per entity.
        let mut nearest: Vec<(i64, i64, f64)> = Vec::new();
        if let Some(vector) = vector {
            let neighbours = if filter.is_some() {
                FILTERED_NEIGHBOURS
            } else {
                CANDIDATES
            };
            let rows: Vec<(i64, i64, f64)> = sqlx::query_as(
                "SELECT c.entity, c.rowid, v.distance
                 FROM search_chunk_vec v
                 JOIN search_chunk c ON c.rowid = v.rowid
                 JOIN search_entity e ON e.rowid = c.entity
                 WHERE v.embedding MATCH ?1 AND k = ?2
                   AND (?3 IS NULL OR e.source IN (SELECT value FROM json_each(?3)))
                 ORDER BY v.distance",
            )
            .bind(vector_bytes(vector)?)
            .bind(i64::try_from(neighbours).unwrap_or(i64::MAX))
            .bind(&filter)
            .fetch_all(&self.pool)
            .await?;
            for row in rows {
                if nearest.iter().all(|seen| seen.0 != row.0) {
                    nearest.push(row);
                }
            }
            nearest.truncate(CANDIDATES);
        }
        let lexical: Vec<i64> = match hybrid::fts_query(text) {
            Some(query) => {
                sqlx::query_scalar(
                    "SELECT e.rowid
                     FROM search_entity_fts f JOIN search_entity e ON e.rowid = f.rowid
                     WHERE search_entity_fts MATCH ?1
                       AND (?2 IS NULL OR e.source IN (SELECT value FROM json_each(?2)))
                     ORDER BY bm25(search_entity_fts, 5.0, 1.0) LIMIT ?3",
                )
                .bind(query)
                .bind(&filter)
                .bind(i64::try_from(CANDIDATES).unwrap_or(i64::MAX))
                .fetch_all(&self.pool)
                .await?
            }
            None => Vec::new(),
        };

        let semantic: Vec<i64> = nearest.iter().map(|n| n.0).collect();
        let best: HashMap<i64, (i64, f64)> = nearest
            .iter()
            .map(|&(entity, chunk, distance)| (entity, (chunk, distance)))
            .collect();
        let mut hits = Vec::new();
        for fused in hybrid::fuse(&[semantic, lexical]).into_iter().take(limit) {
            let row = sqlx::query(
                "SELECT source, id, plan_id, task_id, title, body FROM search_entity WHERE rowid = ?1",
            )
            .bind(fused.key)
            .fetch_one(&self.pool)
            .await?;
            let title: String = row.try_get("title")?;
            let body: String = row.try_get("body")?;
            let found = best.get(&fused.key);
            let text = match found {
                Some(&(chunk, _)) => {
                    let content: String =
                        sqlx::query_scalar("SELECT content FROM search_chunk WHERE rowid = ?1")
                            .bind(chunk)
                            .fetch_one(&self.pool)
                            .await?;
                    // The first chunk opens with the title, which the hit already carries.
                    content
                        .strip_prefix(&title)
                        .map_or(content.clone(), |rest| rest.trim_start().to_owned())
                }
                None => body,
            };
            hits.push(Hit {
                source: source_of(&row.try_get::<String, _>("source")?)?,
                id: row.try_get("id")?,
                plan_id: row.try_get("plan_id")?,
                task_id: row.try_get("task_id")?,
                title,
                snippet: snippet(&text),
                fused: fused.score,
                similarity: found.map(|&(_, distance)| 1.0 - distance),
                text_rank: fused.ranks[1],
                vector_rank: fused.ranks[0],
            });
        }
        Ok(hits)
    }

    /// How many entities are indexed.
    pub async fn count(&self) -> Result<i64, IndexError> {
        Ok(sqlx::query_scalar("SELECT count(*) FROM search_entity")
            .fetch_one(&self.pool)
            .await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_are_cut_at_a_word() {
        assert_eq!(snippet("  short  "), "short");
        let long = "word ".repeat(100);
        let cut = snippet(&long);
        assert!(cut.chars().count() <= SNIPPET_CHARS + 1);
        assert!(cut.ends_with("word…"));
    }
}
