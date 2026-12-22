//! Hybrid query latency at and above v1's corpus size, with synthetic vectors and real-ish text.
//! A measurement, not a check:
//! `cargo nextest run -p ot-search --release --run-ignored only --no-capture -E 'test(/^scale::/)'`

use std::time::{Duration, Instant};

use ot_api::domain::SearchSource;
use ot_search::{Chunk, DIMS, Entity, Index};

/// A small deterministic generator, so runs are comparable without a rand dependency.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn unit_vector(&mut self) -> Vec<f32> {
        let mut v: Vec<f32> = (0..DIMS)
            .map(|_| (self.next() % 2001) as f32 / 1000.0 - 1.0)
            .collect();
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter_mut().for_each(|x| *x /= norm);
        v
    }
}

const WORDS: &[&str] = &[
    "plan",
    "task",
    "worktree",
    "daemon",
    "lease",
    "sqlite",
    "migration",
    "agent",
    "loop",
    "commit",
    "review",
    "search",
    "embedding",
    "vector",
    "subscription",
    "socket",
    "pairing",
    "token",
    "swift",
    "dioxus",
    "replay",
    "fixture",
    "driver",
    "claude",
    "status",
    "ledger",
    "session",
    "import",
    "schema",
    "query",
    "index",
    "crash",
    "recovery",
    "heartbeat",
    "queue",
    "redis",
    "postgres",
    "graphql",
    "boundary",
    "crate",
    "workspace",
    "clippy",
    "nextest",
    "deny",
    "codegen",
    "bindings",
];

#[tokio::test]
#[ignore = "a measurement, not a check"]
async fn query_latency_by_corpus_size() -> anyhow::Result<()> {
    for size in [20_000_usize] {
        let dir = tempfile::tempdir()?;
        let pool = ot_store::open_pool(&dir.path().join("otd.db")).await?;
        let index = Index::open(pool.clone()).await?;
        let mut rng = Lcg(42);
        let start = Instant::now();
        for n in 0..size {
            let content: Vec<&str> = (0..120)
                .map(|_| WORDS[(rng.next() as usize) % WORDS.len()])
                .collect();
            let entity = Entity {
                source: SearchSource::Task,
                id: format!("doc-{n}"),
                plan_id: None,
                task_id: None,
                project_id: None,
                title: format!("{} {}", WORDS[n % WORDS.len()], n),
                body: content.join(" "),
                archived: false,
            };
            let chunk = Chunk {
                text: entity.body.clone(),
                vector: rng.unit_vector(),
            };
            index.upsert(&entity, Some(&[chunk])).await?;
        }
        let built = start.elapsed();
        let mut samples = Vec::new();
        for _ in 0..50 {
            let query = rng.unit_vector();
            let start = Instant::now();
            let hits = index
                .search(
                    "lease recovery after a daemon crash",
                    Some(&query),
                    &[],
                    false,
                    10,
                )
                .await?;
            samples.push(start.elapsed());
            assert_eq!(hits.len(), 10);
        }
        samples.sort();
        let query = rng.unit_vector();
        let bytes: Vec<u8> = query.iter().flat_map(|v| v.to_le_bytes()).collect();
        let start = Instant::now();
        for _ in 0..20 {
            let _: Vec<(i64, f64)> = sqlx::query_as(
                "SELECT rowid, distance FROM search_chunk_vec WHERE embedding MATCH ?1 AND k = 50 ORDER BY distance",
            )
            .bind(&bytes)
            .fetch_all(&pool)
            .await?;
        }
        eprintln!("  vector half alone: {:.1?}", start.elapsed() / 20);
        let start = Instant::now();
        for _ in 0..20 {
            let _: Vec<i64> = sqlx::query_scalar(
                "SELECT rowid FROM search_entity_fts WHERE search_entity_fts MATCH '\"lease\" OR \"recovery\" OR \"daemon\" OR \"crash\"' ORDER BY rank LIMIT 50",
            )
            .fetch_all(&pool)
            .await?;
        }
        eprintln!(
            "  text half alone (matches every doc): {:.1?}",
            start.elapsed() / 20
        );
        let start = Instant::now();
        for _ in 0..20 {
            let _: Vec<i64> = sqlx::query_scalar(
                "SELECT rowid FROM search_entity_fts WHERE search_entity_fts MATCH '\"doc\" OR \"zzz\"' ORDER BY rank LIMIT 50",
            )
            .fetch_all(&pool)
            .await?;
        }
        eprintln!(
            "  text half alone (rare terms): {:.1?}",
            start.elapsed() / 20
        );
        let file = std::fs::metadata(dir.path().join("otd.db"))?.len() as f64 / 1_048_576.0;
        eprintln!(
            "{size:>7} docs: indexed in {built:.1?} ({:.0}/s), query p50 {:.1?} p95 {:.1?}, file {file:.0} MB",
            size as f64 / built.as_secs_f64(),
            samples[25],
            samples[47],
        );
        let _: Duration = samples[0];
    }
    Ok(())
}
