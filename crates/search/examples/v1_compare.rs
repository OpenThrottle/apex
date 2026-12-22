//! The v1 search comparison from the spike review: v1's hybrid algorithm rebuilt on SQLite (FTS5 +
//! sqlite-vec) over an export of v1's corpus with v1's stored vectors, so it can be compared query by
//! query with v1's Postgres ranking. A measurement tool, not product code.
//!
//! `cargo run -p ot-search --release --example v1_compare -- <dir>` where `<dir>` holds
//! `chunks.jsonl` and `entities.jsonl` (exported from v1) and `queries.txt` (the review used
//! `fixtures/search/v1-queries.txt`). Writes `v2.jsonl`. The ranking is `ot_search::hybrid`, the
//! same query building and fusion the daemon's index uses.
//!
//! `cargo run -p ot-search --release --example v1_compare -- --imported <apex.db> <queries.txt> <out.jsonl>`
//! instead measures the importer's result (`ot import v1`): it runs each query through the real
//! [`Index`] over the imported file, with the imported vectors, and writes the same record format
//! as above (entity keys are `plan:<id>` / `task:<id>` / `note:<id>`), for the same comparison
//! against v1's ranking. It needs no export directory.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use ot_search::hybrid::{CANDIDATES, fts_query, fuse};
use ot_search::{Embedder, Index, cosine, default_model_dir};
use serde::Deserialize;
use serde_json::json;
use sqlx::{Row, SqlitePool};

#[derive(Deserialize)]
struct Chunk {
    id: String,
    source: String,
    entity: String,
    content: String,
    embedding: String,
}

#[derive(Deserialize)]
struct Entity {
    source: String,
    id: String,
    title: String,
    body: String,
}

fn vector(text: &str) -> Vec<f32> {
    text.trim_matches(['[', ']'])
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect()
}

fn bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

async fn build(pool: &SqlitePool, dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let done: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE name = 'v1_chunks'")
            .fetch_one(pool)
            .await?;
    if done > 0 {
        return Ok(());
    }
    for statement in [
        "CREATE TABLE v1_chunks (rowid INTEGER PRIMARY KEY, id TEXT, entity_key TEXT, content TEXT, embedding BLOB)",
        "CREATE VIRTUAL TABLE v1_vec USING vec0(embedding float[768] distance_metric=cosine)",
        "CREATE TABLE v1_entities (rowid INTEGER PRIMARY KEY, entity_key TEXT)",
        "CREATE VIRTUAL TABLE v1_fts USING fts5(title, body, tokenize = 'porter unicode61')",
    ] {
        sqlx::query(statement).execute(pool).await?;
    }
    let mut tx = pool.begin().await?;
    for line in std::fs::read_to_string(dir.join("chunks.jsonl"))?.lines() {
        let chunk: Chunk = serde_json::from_str(line)?;
        let v = vector(&chunk.embedding);
        let key = format!("{}:{}", chunk.source, chunk.entity);
        let rowid: i64 = sqlx::query_scalar(
            "INSERT INTO v1_chunks (id, entity_key, content, embedding) VALUES (?1, ?2, ?3, ?4) RETURNING rowid",
        )
        .bind(&chunk.id)
        .bind(&key)
        .bind(&chunk.content)
        .bind(bytes(&v))
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO v1_vec (rowid, embedding) VALUES (?1, ?2)")
            .bind(rowid)
            .bind(bytes(&v))
            .execute(&mut *tx)
            .await?;
    }
    for line in std::fs::read_to_string(dir.join("entities.jsonl"))?.lines() {
        let entity: Entity = serde_json::from_str(line)?;
        let rowid: i64 =
            sqlx::query_scalar("INSERT INTO v1_entities (entity_key) VALUES (?1) RETURNING rowid")
                .bind(format!("{}:{}", entity.source, entity.id))
                .fetch_one(&mut *tx)
                .await?;
        sqlx::query("INSERT INTO v1_fts (rowid, title, body) VALUES (?1, ?2, ?3)")
            .bind(rowid)
            .bind(&entity.title)
            .bind(&entity.body)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// `--imported`: rank each query over an imported apex file with the real index.
async fn imported(db: &Path, queries: &Path, out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let pool = ot_store::open_pool(db).await?;
    let index = Index::open(pool).await?;
    ot_search::use_threads(4);
    let home = PathBuf::from(std::env::var("HOME")?);
    let embedder = Embedder::load(&default_model_dir(&home))?;
    eprintln!("{} entities indexed", index.count().await?);
    let mut out = std::fs::File::create(out)?;
    for query in std::fs::read_to_string(queries)?
        .lines()
        .filter(|l| !l.is_empty())
    {
        let qv = embedder.query(query)?;
        let t = Instant::now();
        // 100 is v1's candidate depth, so the vector ranks of the top five are all in range.
        let hits = index
            .search(query, Some(&qv), &[], false, CANDIDATES)
            .await?;
        let took = t.elapsed();
        let key = |hit: &ot_search::Hit| format!("{}:{}", hit.source.as_str(), hit.id);
        let mut semantic: Vec<_> = hits.iter().filter(|h| h.vector_rank.is_some()).collect();
        semantic.sort_by_key(|hit| hit.vector_rank);
        writeln!(
            out,
            "{}",
            json!({ "query": query,
                    "top": hits.iter().take(5).map(key).collect::<Vec<_>>(),
                    "semantic_top": semantic.iter().take(5).map(|h| key(h)).collect::<Vec<_>>(),
                    "lexical_hits": hits.iter().filter(|h| h.text_rank.is_some()).count(),
                    "ms": took.as_secs_f64() * 1000.0,
                    "vector": format!("[{}]", qv.iter().map(f32::to_string).collect::<Vec<_>>().join(",")) })
        )?;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, db, queries, out] = args.as_slice()
        && flag == "--imported"
    {
        return imported(Path::new(db), Path::new(queries), Path::new(out)).await;
    }
    let dir = PathBuf::from(std::env::args().nth(1).ok_or("usage: v1_compare <dir>")?);
    let pool = ot_store::open_pool(&dir.join("v2.db")).await?;
    let start = Instant::now();
    build(&pool, &dir).await?;
    eprintln!("index ready in {:.1?}", start.elapsed());

    ot_search::use_threads(4);
    let home = PathBuf::from(std::env::var("HOME")?);
    let embedder = Embedder::load(&default_model_dir(&home))?;

    // 1. Vector compatibility: re-embed every 50th chunk and compare with v1's stored vector.
    let rows = sqlx::query("SELECT content, embedding FROM v1_chunks WHERE rowid % 50 = 0")
        .fetch_all(&pool)
        .await?;
    let mut sims = Vec::new();
    for row in &rows {
        let content: String = row.try_get("content")?;
        let stored: Vec<u8> = row.try_get("embedding")?;
        let stored: Vec<f32> = stored
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        sims.push(cosine(&embedder.document(&content)?, &stored));
    }
    sims.sort_by(f32::total_cmp);
    eprintln!(
        "re-embedded {} chunks vs v1's stored vectors: min {:.4}, p5 {:.4}, median {:.4}",
        sims.len(),
        sims[0],
        sims[sims.len() / 20],
        sims[sims.len() / 2]
    );

    // 2. The queries.
    let mut out = std::fs::File::create(dir.join("v2.jsonl"))?;
    for query in std::fs::read_to_string(dir.join("queries.txt"))?
        .lines()
        .filter(|l| !l.is_empty())
    {
        let qv = embedder.query(query)?;
        let t = Instant::now();
        let semantic: Vec<String> = sqlx::query_scalar(
            "SELECT c.entity_key FROM v1_vec v JOIN v1_chunks c ON c.rowid = v.rowid
             WHERE v.embedding MATCH ?1 AND k = ?2 ORDER BY v.distance",
        )
        .bind(bytes(&qv))
        .bind(i64::try_from(CANDIDATES)?)
        .fetch_all(&pool)
        .await?;
        let lexical: Vec<String> = match fts_query(query) {
            Some(fts) => {
                sqlx::query_scalar(
                    "SELECT e.entity_key FROM v1_fts f JOIN v1_entities e ON e.rowid = f.rowid
                     WHERE v1_fts MATCH ?1 ORDER BY bm25(v1_fts, 5.0, 1.0) LIMIT ?2",
                )
                .bind(fts)
                .bind(i64::try_from(CANDIDATES)?)
                .fetch_all(&pool)
                .await?
            }
            None => Vec::new(),
        };
        let took = t.elapsed();
        let top: Vec<String> = fuse(&[semantic.clone(), lexical.clone()])
            .into_iter()
            .take(5)
            .map(|fused| fused.key)
            .collect();
        writeln!(
            out,
            "{}",
            json!({ "query": query, "top": top, "semantic_top": &semantic[..5.min(semantic.len())],
                    "lexical_hits": lexical.len(), "ms": took.as_secs_f64() * 1000.0,
                    "vector": format!("[{}]", qv.iter().map(f32::to_string).collect::<Vec<_>>().join(",")) })
        )?;
    }
    eprintln!("wrote {}", dir.join("v2.jsonl").display());
    Ok(())
}
