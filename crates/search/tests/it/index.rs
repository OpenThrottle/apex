//! The hybrid index with hand-made vectors, so no model is needed.

use ot_api::domain::SearchSource;
use ot_search::{Chunk, DIMS, Entity, Index};

fn unit(axis: usize) -> Vec<f32> {
    let mut v = vec![0.0; DIMS];
    v[axis] = 1.0;
    v
}

fn blend(a: usize, b: usize) -> Vec<f32> {
    let mut v = vec![0.0; DIMS];
    v[a] = 0.8;
    v[b] = 0.6;
    v
}

fn entity(source: SearchSource, id: &str, title: &str, body: &str) -> Entity {
    Entity {
        source,
        id: id.to_owned(),
        plan_id: None,
        task_id: None,
        project_id: None,
        title: title.to_owned(),
        body: body.to_owned(),
        archived: false,
    }
}

fn task(id: &str, title: &str, body: &str) -> Entity {
    entity(SearchSource::Task, id, title, body)
}

fn chunk(text: &str, vector: Vec<f32>) -> Chunk {
    Chunk {
        text: text.to_owned(),
        vector,
    }
}

async fn index() -> anyhow::Result<(tempfile::TempDir, Index)> {
    let dir = tempfile::tempdir()?;
    let pool = ot_store::open_pool(&dir.path().join("otd.db")).await?;
    Ok((dir, Index::open(pool).await?))
}

fn ids(hits: &[ot_search::Hit]) -> Vec<&str> {
    hits.iter().map(|h| h.id.as_str()).collect()
}

#[tokio::test]
async fn vectors_and_words_are_fused_per_entity() -> anyhow::Result<()> {
    let (_dir, index) = index().await?;
    index
        .upsert(
            &task("near", "Lease reclaim", "jobs resume after a crash"),
            Some(&[chunk("jobs resume after a crash", unit(0))]),
        )
        .await?;
    index
        .upsert(
            &task("worded", "Unrelated vector", "the word sqlite appears here"),
            Some(&[chunk("the word sqlite appears here", unit(1))]),
        )
        .await?;
    index
        .upsert(
            &task("both", "SQLite leases", "sqlite lease reclaim"),
            Some(&[chunk("sqlite lease reclaim", blend(0, 2))]),
        )
        .await?;

    let hits = index
        .search("sqlite", Some(&unit(0)), &[], false, 10)
        .await?;
    assert_eq!(
        ids(&hits)[0],
        "both",
        "found by both rankings, so it fuses highest: {hits:#?}"
    );
    let near = hits
        .iter()
        .find(|h| h.id == "near")
        .ok_or_else(|| anyhow::anyhow!("near missing"))?;
    assert!((near.similarity.unwrap_or_default() - 1.0).abs() < 1e-6);
    assert_eq!((near.text_rank, near.vector_rank), (None, Some(1)));
    assert_eq!(near.snippet, "jobs resume after a crash");
    let worded = hits
        .iter()
        .find(|h| h.id == "worded")
        .ok_or_else(|| anyhow::anyhow!("worded missing"))?;
    assert!(worded.text_rank.is_some());
    assert!(worded.fused > 0.0);
    Ok(())
}

#[tokio::test]
async fn many_chunks_of_one_entity_are_one_hit_ranked_by_its_best_chunk() -> anyhow::Result<()> {
    let (_dir, index) = index().await?;
    index
        .upsert(
            &task("long", "Long description", "intro words then a detail"),
            Some(&[
                chunk("Long description\n\nintro words", unit(5)),
                chunk("then the detail that matters", unit(0)),
                chunk("a closing paragraph", unit(7)),
            ]),
        )
        .await?;
    index
        .upsert(
            &task("other", "Other", "elsewhere"),
            Some(&[chunk("elsewhere", blend(0, 9))]),
        )
        .await?;
    let hits = index.search("", Some(&unit(0)), &[], false, 10).await?;
    assert_eq!(
        ids(&hits),
        ["long", "other"],
        "one hit per entity: {hits:#?}"
    );
    assert_eq!(
        hits[0].snippet, "then the detail that matters",
        "the best chunk"
    );
    assert_eq!(hits[0].vector_rank, Some(1));
    assert_eq!(hits[1].vector_rank, Some(2));
    assert!((hits[1].similarity.unwrap_or_default() - 0.8).abs() < 1e-5);
    Ok(())
}

#[tokio::test]
async fn the_words_are_anded_and_the_title_outweighs_the_body() -> anyhow::Result<()> {
    let (_dir, index) = index().await?;
    index
        .upsert(
            &task("title", "Zebra crossing", "nothing relevant here"),
            None,
        )
        .await?;
    index
        .upsert(
            &task("body", "Plain", "a zebra crossing is mentioned once"),
            None,
        )
        .await?;
    index
        .upsert(&task("half", "Zebra only", "no road marking"), None)
        .await?;

    let hits = index.search("zebra crossing", None, &[], false, 10).await?;
    assert_eq!(
        ids(&hits),
        ["title", "body"],
        "both words must match (AND), the title match first: {hits:#?}"
    );
    assert_eq!(hits[0].text_rank, Some(1));
    assert_eq!(hits[0].vector_rank, None);
    assert_eq!(hits[0].similarity, None);
    assert_eq!(
        hits[0].snippet, "nothing relevant here",
        "no chunk: the body"
    );
    // Stopwords are dropped, so they cannot make a query fail to match.
    assert_eq!(
        index
            .search("the zebra crossing", None, &[], false, 10)
            .await?
            .len(),
        2
    );
    assert!(
        index
            .search("what is the", None, &[], false, 10)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn upsert_replaces_text_and_vectors() -> anyhow::Result<()> {
    let (_dir, index) = index().await?;
    index
        .upsert(
            &task("a", "old title", "obsolete words"),
            Some(&[chunk("obsolete words", unit(0))]),
        )
        .await?;
    index
        .upsert(
            &task("a", "new title", "fresh words"),
            Some(&[chunk("fresh words", unit(5))]),
        )
        .await?;

    assert_eq!(index.count().await?, 1);
    assert!(
        index
            .search("obsolete", None, &[], false, 5)
            .await?
            .is_empty()
    );
    let stale = index.search("", Some(&unit(0)), &[], false, 5).await?;
    assert!(
        stale.iter().all(|h| h.similarity.is_none_or(|s| s < 0.5)),
        "the old vector is gone: {stale:#?}"
    );
    let hits = index.search("fresh", Some(&unit(5)), &[], false, 5).await?;
    assert_eq!(
        (hits[0].id.as_str(), hits[0].text_rank, hits[0].vector_rank),
        ("a", Some(1), Some(1))
    );
    let held = index
        .get(SearchSource::Task, "a")
        .await?
        .map(|i| (i.entity.title, i.embedded));
    assert_eq!(held, Some(("new title".to_owned(), true)));
    Ok(())
}

#[tokio::test]
async fn removing_an_entity_removes_its_text_and_vectors() -> anyhow::Result<()> {
    let (_dir, index) = index().await?;
    index
        .upsert(
            &task("gone", "Vanishing", "ephemeral"),
            Some(&[chunk("ephemeral", unit(3))]),
        )
        .await?;
    index
        .upsert(
            &task("stays", "Staying", "durable"),
            Some(&[chunk("durable", unit(4))]),
        )
        .await?;
    assert!(index.remove(SearchSource::Task, "gone").await?);
    assert!(
        !index.remove(SearchSource::Task, "gone").await?,
        "already gone"
    );
    assert_eq!(index.count().await?, 1);
    assert!(
        index
            .search("ephemeral", None, &[], false, 5)
            .await?
            .is_empty()
    );
    let hits = index.search("", Some(&unit(3)), &[], false, 5).await?;
    assert_eq!(
        ids(&hits),
        ["stays"],
        "only the surviving entity has a vector"
    );
    assert!(index.get(SearchSource::Task, "gone").await?.is_none());
    Ok(())
}

#[tokio::test]
async fn sources_filter_both_halves() -> anyhow::Result<()> {
    let (_dir, index) = index().await?;
    for (source, id) in [
        (SearchSource::Plan, "p"),
        (SearchSource::Task, "t"),
        (SearchSource::Note, "n"),
    ] {
        index
            .upsert(
                &entity(source, id, "Shared heading", "shared body"),
                Some(&[chunk("shared body", unit(1))]),
            )
            .await?;
    }
    assert_eq!(
        index
            .search("shared", Some(&unit(1)), &[], false, 10)
            .await?
            .len(),
        3
    );
    let only = index
        .search(
            "shared",
            Some(&unit(1)),
            &[SearchSource::Note, SearchSource::Plan],
            false,
            10,
        )
        .await?;
    let mut found = ids(&only);
    found.sort_unstable();
    assert_eq!(found, ["n", "p"]);
    let lexical = index
        .search("shared", None, &[SearchSource::Task], false, 10)
        .await?;
    assert_eq!(ids(&lexical), ["t"]);
    assert_eq!(lexical[0].source, SearchSource::Task);
    Ok(())
}

#[tokio::test]
async fn the_limit_applies_after_fusion() -> anyhow::Result<()> {
    let (_dir, index) = index().await?;
    for n in 0..5 {
        index
            .upsert(&task(&format!("t{n}"), "common", "common words"), None)
            .await?;
    }
    assert_eq!(index.search("common", None, &[], false, 3).await?.len(), 3);
    Ok(())
}

#[tokio::test]
async fn lexical_only_entities_are_listed_as_not_embedded() -> anyhow::Result<()> {
    let (_dir, index) = index().await?;
    index.upsert(&task("a", "A", "words"), None).await?;
    index
        .upsert(&task("b", "B", "words"), Some(&[chunk("words", unit(2))]))
        .await?;
    let mut listed = index.indexed(SearchSource::Task).await?;
    listed.sort();
    assert_eq!(listed, [("a".to_owned(), false), ("b".to_owned(), true)]);
    assert!(index.indexed(SearchSource::Plan).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn query_punctuation_is_not_fts_syntax() -> anyhow::Result<()> {
    let (_dir, index) = index().await?;
    index
        .upsert(&task("a", "t", "ot-loop: plan \"runs\" (AND) NOT"), None)
        .await?;
    let hits = index
        .search("ot-loop: \"runs\" AND (NOT", None, &[], false, 5)
        .await?;
    assert_eq!(hits.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_wrong_width_vector_is_refused() -> anyhow::Result<()> {
    let (_dir, index) = index().await?;
    assert!(
        index
            .upsert(&task("a", "t", "c"), Some(&[chunk("c", vec![1.0, 0.0])]))
            .await
            .is_err()
    );
    assert_eq!(index.count().await?, 0, "nothing half-written");
    assert!(
        index
            .search("x", Some(&[1.0]), &[], false, 5)
            .await
            .is_err()
    );
    Ok(())
}

/// A search running while the same entities are re-indexed and removed never fails: it reads one
/// snapshot, and skips a hit whose row is gone (the daemon's search test hit this under load).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn searching_while_entities_are_reindexed_never_fails() -> anyhow::Result<()> {
    let (_dir, index) = index().await?;
    let names = ["alpha", "beta", "gamma"];
    for (axis, name) in names.iter().enumerate() {
        index
            .upsert(
                &task(name, &format!("Churn {name}"), "churn body"),
                Some(&[chunk("churn body", unit(axis))]),
            )
            .await?;
    }

    let writer = {
        let index = index.clone();
        tokio::spawn(async move {
            for round in 0..200_usize {
                let name = names[round % names.len()];
                if round % 3 == 0 {
                    index.remove(SearchSource::Task, name).await?;
                }
                index
                    .upsert(
                        &task(name, &format!("Churn {name}"), "churn body"),
                        Some(&[chunk("churn body", unit(round % 4))]),
                    )
                    .await?;
            }
            anyhow::Ok(())
        })
    };
    for round in 0..300_usize {
        let vector = (round % 2 == 0).then(|| unit(round % 4));
        index
            .search("churn", vector.as_deref(), &[], false, 10)
            .await?;
    }
    writer.await??;
    Ok(())
}

/// An archived chat is indexed but found only by a search that asks for archived entities, and
/// its hits say it is archived (OT plan 01a29ab9).
#[tokio::test]
async fn an_archived_chat_is_found_only_when_asked_for() -> anyhow::Result<()> {
    let (_dir, index) = index().await?;
    let archived = Entity {
        archived: true,
        ..entity(
            SearchSource::Chat,
            "old",
            "Old thread",
            "the quasar filter reply",
        )
    };
    index
        .upsert(
            &archived,
            Some(&[chunk("the quasar filter reply", unit(0))]),
        )
        .await?;
    index
        .upsert(
            &entity(SearchSource::Chat, "live", "Live thread", "another quasar"),
            Some(&[chunk("another quasar", unit(1))]),
        )
        .await?;
    for vector in [None, Some(unit(0))] {
        let default = index
            .search("quasar", vector.as_deref(), &[], false, 10)
            .await?;
        assert_eq!(ids(&default), ["live"]);
        let all = index
            .search("quasar", vector.as_deref(), &[SearchSource::Chat], true, 10)
            .await?;
        let mut found: Vec<(&str, bool)> = all
            .iter()
            .map(|hit| (hit.id.as_str(), hit.archived))
            .collect();
        found.sort_unstable();
        assert_eq!(found, [("live", false), ("old", true)]);
    }
    // Unarchived: indexed again with the flag off, it is found by default.
    index
        .upsert(
            &Entity {
                archived: false,
                ..archived
            },
            None,
        )
        .await?;
    let hits = index.search("quasar", None, &[], false, 10).await?;
    let mut found = ids(&hits);
    found.sort_unstable();
    assert_eq!(found, ["live", "old"]);
    Ok(())
}
