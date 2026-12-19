//! Tests that need the real model in `~/.openthrottle/models`. Each one skips, saying so, when the
//! model is absent (CI has no model cache).

use std::path::PathBuf;
use std::time::Instant;

use ot_search::{Embedder, LazyEmbedder, cosine, default_model_dir};

fn embedder() -> anyhow::Result<Option<Embedder>> {
    let dir = default_model_dir(&PathBuf::from(std::env::var("HOME")?));
    if !dir.join("onnx/model_quantized.onnx").exists() {
        eprintln!("skipped: no model at {}", dir.display());
        return Ok(None);
    }
    ot_search::use_threads(4);
    Ok(Some(Embedder::load(&dir)?))
}

#[test]
fn related_text_is_nearer_than_unrelated() -> anyhow::Result<()> {
    let Some(embedder) = embedder()? else {
        return Ok(());
    };
    let query = embedder.query("how do jobs recover after the daemon crashes?")?;
    let related =
        embedder.document("A job whose lease expired is claimed again by the next worker.")?;
    let unrelated = embedder.document("The marketing site uses a serif font for headings.")?;
    assert_eq!(query.len(), ot_search::DIMS);
    assert!(
        (cosine(&query, &query) - 1.0).abs() < 1e-4,
        "vectors are unit length"
    );
    assert!(cosine(&query, &related) > cosine(&query, &unrelated) + 0.1);
    Ok(())
}

/// Loaded on first use, shared by concurrent first users, dropped after the idle period, and
/// loaded again by the next call.
#[tokio::test]
async fn the_lazy_embedder_loads_on_use_and_drops_when_idle() -> anyhow::Result<()> {
    let dir = default_model_dir(&PathBuf::from(std::env::var("HOME")?));
    if !dir.join("onnx/model_quantized.onnx").exists() {
        eprintln!("skipped: no model at {}", dir.display());
        return Ok(());
    }
    let idle = std::time::Duration::from_millis(600);
    let lazy = LazyEmbedder::new(&dir, idle, 4);
    assert!(!lazy.is_loaded(), "nothing is loaded until it is asked for");

    let (a, b) = tokio::join!(lazy.query("lease reclaim"), lazy.query("lease reclaim"));
    assert_eq!(a?, b?, "two first callers, one model");
    // Held while checked: on a busy machine the idle period can pass before the check runs, and
    // the sweeper never drops a model a caller holds.
    let held = lazy.get().await?;
    assert!(lazy.is_loaded());
    drop(held);
    let vectors = lazy
        .documents(vec!["one".to_owned(), "two".to_owned()])
        .await?;
    assert_eq!(vectors.len(), 2);
    assert_eq!(vectors[0].len(), ot_search::DIMS);

    tokio::time::sleep(idle * 3).await;
    assert!(!lazy.is_loaded(), "dropped after idling");
    assert_eq!(lazy.query("again").await?.len(), ot_search::DIMS);
    let held = lazy.get().await?;
    assert!(lazy.is_loaded(), "and loaded again on the next call");
    drop(held);
    Ok(())
}

#[derive(serde::Deserialize)]
struct Pairs {
    pairs: Vec<Pair>,
}

#[derive(serde::Deserialize)]
struct Pair {
    query: String,
    content: String,
    v1_similarity: f32,
}

/// v1 stores `search_document: <content>` vectors and compares them with `search_query: <query>`
/// ones. If this crate embeds the same way, its cosine matches v1's to within quantisation noise.
#[test]
fn similarities_match_v1() -> anyhow::Result<()> {
    let Some(embedder) = embedder()? else {
        return Ok(());
    };
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/search/v1-similarity.json"
    );
    let pairs: Pairs = serde_json::from_str(&std::fs::read_to_string(fixture)?)?;
    let mut worst = 0.0_f32;
    for pair in &pairs.pairs {
        let start = Instant::now();
        let ours = cosine(
            &embedder.query(&pair.query)?,
            &embedder.document(&pair.content)?,
        );
        let delta = (ours - pair.v1_similarity).abs();
        eprintln!(
            "{:<45} v1 {:.4}  ours {ours:.4}  delta {delta:.4}  ({:?})",
            pair.query,
            pair.v1_similarity,
            start.elapsed()
        );
        worst = worst.max(delta);
    }
    assert!(worst < 0.01, "worst delta {worst}");
    Ok(())
}

fn rss_mb() -> f64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .unwrap_or_default();
    out / 1024.0
}

/// Throughput by input length and thread count, and resident memory. A measurement, not a check:
/// `cargo nextest run -p ot-search --release --run-ignored only --no-capture -E 'test(throughput)'`
#[test]
#[ignore = "a measurement, not a check"]
fn throughput() -> anyhow::Result<()> {
    let before = rss_mb();
    let Some(embedder) = embedder()? else {
        return Ok(());
    };
    eprintln!("RSS: {before:.0} MB before load, {:.0} MB after", rss_mb());
    let words =
        "the daemon claims a job by writing its lease and renews it while the handler runs ";
    for threads in [1, 4, 8] {
        ot_search::use_threads(threads);
        for (label, repeat) in [
            ("~32 tokens", 2),
            ("~128 tokens", 8),
            ("~512 tokens", 32),
            ("2048 tokens", 200),
        ] {
            let text = words.repeat(repeat);
            embedder.document(&text)?;
            let runs = if repeat > 100 { 2 } else { 6 };
            let start = Instant::now();
            for _ in 0..runs {
                embedder.document(&text)?;
            }
            eprintln!(
                "threads {threads}  {label:<12} {:>8.1?} per doc",
                start.elapsed() / runs
            );
        }
    }
    eprintln!("RSS after runs: {:.0} MB", rss_mb());
    Ok(())
}
