//! Search through a real `otd`: plans, tasks and notes are indexed after they are written, found by
//! `search.query`, and kept in step as they change. Most tests run with no embedding model (the
//! full-text half); one uses the real model and skips when it is absent.

use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use anyhow::Context as _;
use ot_client::domain::{
    NewNote, NewPlan, NewTask, NotePatch, Patch, PlanPatch, SearchMode, SearchResults,
    SearchSource, TaskPatch,
};
use ot_client::{Client, ClientError, OtApiClient, codes};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// How long the full-text tests poll. Indexing is a background job: a drain that hits a busy
/// database retries after 5 s, so this allows several retries on a loaded machine.
const INDEXED: Duration = Duration::from_secs(30);

/// How long the model test waits for the model to load, then how long it polls for the index:
/// embedding on a loaded CPU is slow. Together they stay under nextest's 5-minute kill, so the
/// test's own message is what a failure shows.
const MODEL_LOADED: Duration = Duration::from_secs(90);
const EMBEDDED: Duration = Duration::from_secs(180);

async fn search(
    client: &Client,
    query: &str,
    sources: Option<Vec<SearchSource>>,
) -> anyhow::Result<SearchResults> {
    Ok(client
        .search_query(query.to_owned(), None, sources, None, None)
        .await?)
}

/// Poll `query` until `done` accepts its hits: indexing runs in a job, a moment after the write.
/// Gives up after `patience`, saying what the last search answered.
async fn search_until(
    client: &Client,
    query: &str,
    what: &str,
    patience: Duration,
    done: impl Fn(&SearchResults) -> bool,
) -> anyhow::Result<SearchResults> {
    let deadline = tokio::time::Instant::now() + patience;
    loop {
        let results = search(client, query, None).await?;
        if done(&results) {
            return Ok(results);
        }
        if tokio::time::Instant::now() >= deadline {
            let titles: Vec<&str> = results.hits.iter().map(|hit| hit.title.as_str()).collect();
            anyhow::bail!(
                "{query:?}: never {what} in {patience:?}; the last search: mode {:?}, reason {:?}, \
                 model_loading {}, hits {titles:?}",
                results.mode,
                results.reason,
                results.model_loading,
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Search once the embedding model has loaded, or failed to. The client gives up on a request after
/// 60 s, which a loaded machine can need: asking again joins the load already under way.
async fn search_with_model(client: &Client, query: &str) -> anyhow::Result<SearchResults> {
    let answer = async {
        loop {
            match client
                .search_query(query.to_owned(), None, None, Some(true), None)
                .await
            {
                Err(ClientError::RequestTimeout) => {}
                answer => return answer,
            }
        }
    };
    Ok(tokio::time::timeout(MODEL_LOADED, answer)
        .await
        .with_context(|| format!("the embedding model did not load in {MODEL_LOADED:?}"))??)
}

async fn found(client: &Client, query: &str) -> anyhow::Result<SearchResults> {
    search_until(client, query, "found anything", INDEXED, |r| {
        !r.hits.is_empty()
    })
    .await
}

async fn gone(client: &Client, query: &str) -> anyhow::Result<()> {
    search_until(client, query, "went away", INDEXED, |r| r.hits.is_empty()).await?;
    Ok(())
}

fn plan(title: &str, description: &str) -> NewPlan {
    NewPlan {
        title: title.to_owned(),
        description: Some(description.to_owned()),
        author: "visormatt".to_owned(),
        category: "spike".to_owned(),
        ..NewPlan::default()
    }
}

fn ids(results: &SearchResults) -> Vec<&str> {
    results.hits.iter().map(|hit| hit.id.as_str()).collect()
}

#[tokio::test]
async fn plans_tasks_and_notes_are_found_and_follow_their_changes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    let plan = client
        .plan_create(plan(
            "Zebrafish migration",
            "moving the aquarium to the cloud",
        ))
        .await?;
    let task = client
        .task_create(NewTask {
            description: Some("tune every octave before the recital".to_owned()),
            ..NewTask::new(plan.id, "Calibrate the xylophone")
        })
        .await?;
    let note = client
        .note_create(NewNote {
            content: "Remember the quokka feeding automation\nthe keeper starts at six".to_owned(),
            tags: vec!["zoo".to_owned(), "chores".to_owned()],
            ..NewNote::default()
        })
        .await?;

    // Each kind is found by a word of its own, with the fields a client needs.
    let hits = found(&client, "aquarium").await?;
    assert_eq!(hits.mode, SearchMode::Lexical, "no model in this test");
    assert!(
        hits.reason
            .as_deref()
            .is_some_and(|r| r.contains("no-model")),
        "the reason names the folder: {:?}",
        hits.reason
    );
    let hit = &hits.hits[0];
    assert_eq!(hit.source, SearchSource::Plan);
    assert_eq!(hit.id, plan.id.to_string());
    assert_eq!((hit.plan_id, hit.task_id), (Some(plan.id), None));
    assert_eq!(hit.title, "Zebrafish migration");
    assert_eq!(hit.snippet, "moving the aquarium to the cloud");
    assert_eq!(
        (hit.text_rank, hit.vector_rank, hit.similarity),
        (Some(1), None, None)
    );
    assert!(hit.score > 0.0);

    let hits = found(&client, "xylophone").await?;
    let hit = &hits.hits[0];
    assert_eq!(hit.source, SearchSource::Task);
    assert_eq!(hit.id, task.id.to_string());
    assert_eq!((hit.plan_id, hit.task_id), (Some(plan.id), Some(task.id)));
    // The words of the title and the body all count: AND, not OR.
    assert_eq!(
        ids(&found(&client, "xylophone octave recital").await?),
        [task.id.to_string()]
    );
    assert!(
        search(&client, "xylophone quokka", None)
            .await?
            .hits
            .is_empty()
    );

    let hits = found(&client, "quokka").await?;
    let hit = &hits.hits[0];
    assert_eq!(hit.source, SearchSource::Note);
    assert_eq!(hit.id, note.id.to_string());
    assert_eq!((hit.plan_id, hit.task_id), (None, None));
    assert_eq!(hit.title, "Remember the quokka feeding automation");
    assert_eq!(
        ids(&found(&client, "zoo").await?),
        [note.id.to_string()],
        "tags are indexed"
    );

    // A task carries its plan's title, so the plan's name finds both; `sources` narrows it.
    let both = found(&client, "zebrafish").await?;
    assert_eq!(both.hits.len(), 2);
    let tasks_only = search(&client, "zebrafish", Some(vec![SearchSource::Task])).await?;
    assert_eq!(ids(&tasks_only), [task.id.to_string()]);

    // `limit` caps the hits.
    for n in 0..3 {
        client
            .task_create(NewTask::new(plan.id, format!("Pelican census {n}")))
            .await?;
    }
    search_until(&client, "pelican", "found three", INDEXED, |r| {
        r.hits.len() == 3
    })
    .await?;
    let two = client
        .search_query("pelican".to_owned(), Some(2), None, None, None)
        .await?;
    assert_eq!(two.hits.len(), 2);

    // Edits: new words appear and old ones go.
    client
        .task_update(
            task.id,
            TaskPatch {
                title: Some("Calibrate the glockenspiel".to_owned()),
                ..TaskPatch::default()
            },
        )
        .await?;
    found(&client, "glockenspiel").await?;
    gone(&client, "xylophone").await?;
    client
        .note_update(
            note.id,
            NotePatch {
                tags: Some(vec!["menagerie".to_owned()]),
                ..NotePatch::default()
            },
        )
        .await?;
    found(&client, "menagerie").await?;
    gone(&client, "zoo").await?;
    client
        .plan_update(
            plan.id,
            PlanPatch {
                title: Some("Narwhal migration".to_owned()),
                description: Patch::Set("moving the sonar buoys".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    let renamed = search_until(&client, "narwhal", "found plan and tasks", INDEXED, |r| {
        r.hits.len() == 5
    })
    .await?;
    assert_eq!(
        renamed.hits[0].source,
        SearchSource::Plan,
        "the plan's own title ranks first"
    );
    gone(&client, "zebrafish").await?;
    gone(&client, "aquarium").await?;

    // Deletes: the note, then the plan and with it every task.
    client.note_delete(note.id).await?;
    gone(&client, "quokka").await?;
    client.plan_delete(plan.id).await?;
    gone(&client, "narwhal").await?;
    gone(&client, "glockenspiel").await?;
    gone(&client, "pelican").await?;

    assert!(is_code(
        &client
            .search_query("  ".to_owned(), None, None, None, None)
            .await,
        codes::INVALID
    ));
    Ok(())
}

#[tokio::test]
async fn marks_made_before_a_crash_are_indexed_after_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let plan = client
        .plan_create(plan("Durable marks", "survive the crash"))
        .await?;
    // Killed with no chance to finish: whether or not the first daemon got to index it, the mark
    // is in the same transaction as the write, so the next daemon finishes the job.
    otd.kill9().await?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client2 = otd.unix().await?;
    let hits = found(&client2, "durable").await?;
    assert_eq!(hits.hits[0].id, plan.id.to_string());
    drop(client);
    Ok(())
}

/// The real model, with a query that shares no words with the task it should find.
#[tokio::test]
async fn with_the_model_search_is_hybrid_and_finds_by_meaning() -> anyhow::Result<()> {
    let home = std::env::var("HOME")?;
    let model = format!("{home}/.openthrottle/models/nomic-ai/nomic-embed-text-v1.5");
    if !std::path::Path::new(&model)
        .join("onnx/model_quantized.onnx")
        .exists()
    {
        eprintln!("skipped: no model at {model}");
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_with(
        dir.path(),
        // Not FAST: a heartbeat starved while the model embeds would lose a 5 s lease, and the
        // drain would start again.
        Timing {
            lease_ms: 60_000,
            ..FAST
        },
        &["--model-dir", &model, "--embedder-idle-ms", "600000"],
    )
    .await?;
    let client = otd.unix().await?;
    let plan = client
        .plan_create(plan("Housekeeping", "odds and ends"))
        .await?;
    let lease = client
        .task_create(NewTask {
            description: Some(
                "A job whose lease expired is claimed again by the next worker.".to_owned(),
            ),
            ..NewTask::new(plan.id, "Reclaim expired leases")
        })
        .await?;
    client
        .task_create(NewTask {
            description: Some("The marketing site uses a serif font for headings.".to_owned()),
            ..NewTask::new(plan.id, "Marketing site typography")
        })
        .await?;

    let query = "how do jobs recover after the daemon crashes?";
    let loaded = search_with_model(&client, query).await?;
    assert_eq!(
        loaded.mode,
        SearchMode::Hybrid,
        "the model is not in use: {:?}",
        loaded.reason
    );
    let results = search_until(&client, query, "found the lease task", EMBEDDED, |r| {
        r.hits.iter().any(|h| h.task_id == Some(lease.id))
    })
    .await?;
    assert_eq!((results.mode, &results.reason), (SearchMode::Hybrid, &None));
    let top = &results.hits[0];
    assert_eq!(top.id, lease.id.to_string(), "{results:#?}");
    assert_eq!(top.vector_rank, Some(1));
    assert!(top.similarity.is_some_and(|s| s > 0.4), "{top:#?}");
    assert_eq!(top.text_rank, None, "no entity has every word of the query");
    assert!(top.snippet.contains("lease expired"));

    // A word of the title also fuses in the lexical ranking.
    let both = search(&client, "leases", None).await?;
    assert!(
        both.hits
            .iter()
            .any(|h| h.id == lease.id.to_string() && h.text_rank.is_some())
    );
    Ok(())
}
