//! Indexing and querying over a real store, with no embedding model (the lexical path): the drain,
//! the backfill and the queue.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use ot_jobs::Jobs;
use ot_loop::{SEARCH_INDEX, Search, SearchQueue};
use ot_search::{DIMS, EmbedError, Encode, Index, LazyEmbedder, MODEL_FILES, TEXT_VERSION};
use ot_store::Store;
use ot_store::domain::{
    ChatAccess, ContextItem, ContextItemPatch, ContextKind, NewChat, NewChatTurn, NewContextItem,
    NewContextSource, NewNote, NewPlan, NewProject, NewRepository, NewTask, Patch, PlanPatch,
    ProjectId, SearchMode, SearchSource, TaskPatch, TurnStatus, WorkStatus,
};
use tokio_util::sync::CancellationToken;

struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    search: Search,
    jobs: Jobs,
}

async fn fixture() -> anyhow::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let search = Search::open(
        store.clone(),
        &dir.path().join("no-model"),
        Duration::from_secs(60),
    )
    .await?;
    let jobs = Jobs::new(store.pool().clone(), Duration::from_secs(30));
    Ok(Fixture {
        _dir: dir,
        store,
        search,
        jobs,
    })
}

fn new_plan(title: &str) -> NewPlan {
    NewPlan {
        title: title.to_owned(),
        author: "visormatt".to_owned(),
        category: "spike".to_owned(),
        ..NewPlan::default()
    }
}

async fn drain(fx: &Fixture) -> anyhow::Result<usize> {
    Ok(fx.search.drain(&CancellationToken::new()).await?)
}

async fn count(fx: &Fixture, query: &str) -> anyhow::Result<usize> {
    Ok(fx
        .search
        .query(query, 10, &[], false, false)
        .await?
        .hits
        .len())
}

#[tokio::test]
async fn the_drain_indexes_what_is_marked_and_clears_the_marks() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let plan = fx.store.create_plan(new_plan("Quasar survey")).await?;
    fx.store
        .create_task(NewTask::new(plan.id, "Catalogue pulsars"))
        .await?;
    fx.store
        .create_note(NewNote {
            content: "Nebula observations".to_owned(),
            ..NewNote::default()
        })
        .await?;
    assert_eq!(fx.store.search_dirty_count().await?, 3);
    assert_eq!(count(&fx, "pulsars").await?, 0, "nothing is indexed inline");

    assert_eq!(drain(&fx).await?, 3);
    assert_eq!(fx.store.search_dirty_count().await?, 0);
    let results = fx.search.query("pulsars", 10, &[], false, false).await?;
    assert_eq!(results.mode, SearchMode::Lexical);
    assert!(results.reason.is_some_and(|r| r.contains("no-model")));
    assert_eq!(results.hits.len(), 1);
    assert_eq!(results.hits[0].source, SearchSource::Task);
    assert!(!fx.search.model_loaded());
    // Nothing left to do.
    assert_eq!(drain(&fx).await?, 0);
    Ok(())
}

#[tokio::test]
async fn edits_and_deletes_reach_the_index() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let plan = fx.store.create_plan(new_plan("Quasar survey")).await?;
    let task = fx
        .store
        .create_task(NewTask::new(plan.id, "Catalogue pulsars"))
        .await?;
    drain(&fx).await?;

    // A status change is not indexed text.
    fx.store
        .update_task(
            task.id,
            TaskPatch {
                status: Some(WorkStatus::Completed),
                ..TaskPatch::default()
            },
        )
        .await?;
    assert_eq!(fx.store.search_dirty_count().await?, 0);

    fx.store
        .update_plan(
            plan.id,
            PlanPatch {
                title: Some("Magnetar survey".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(
        drain(&fx).await?,
        2,
        "the plan and its task, which names the plan"
    );
    assert_eq!(count(&fx, "quasar").await?, 0);
    assert_eq!(count(&fx, "magnetar").await?, 2);

    fx.store.delete_plan(plan.id).await?;
    assert_eq!(drain(&fx).await?, 2);
    assert_eq!(count(&fx, "magnetar").await?, 0);
    assert_eq!(count(&fx, "pulsars").await?, 0);
    Ok(())
}

#[tokio::test]
async fn the_backfill_marks_what_the_index_lacks_or_should_not_hold() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let plan = fx.store.create_plan(new_plan("Backfilled plan")).await?;
    let task = fx
        .store
        .create_task(NewTask::new(plan.id, "Backfilled task"))
        .await?;
    // A database from before indexing: the entities exist, nothing is marked or indexed.
    for mark in fx.store.search_dirty_batch(100).await? {
        fx.store.clear_search_dirty(&mark).await?;
    }
    assert_eq!(drain(&fx).await?, 0);
    assert_eq!(count(&fx, "backfilled").await?, 0);

    assert_eq!(fx.search.backfill().await?, 2);
    assert_eq!(drain(&fx).await?, 2);
    assert_eq!(count(&fx, "backfilled").await?, 2);
    assert_eq!(
        fx.search.backfill().await?,
        0,
        "indexed (without a model there is nothing more to add)"
    );

    // An index entry whose entity is gone, as after restoring an older database.
    fx.store.delete_task(task.id).await?;
    for mark in fx.store.search_dirty_batch(100).await? {
        fx.store.clear_search_dirty(&mark).await?;
    }
    assert_eq!(count(&fx, "backfilled").await?, 2, "stale until backfilled");
    assert_eq!(fx.search.backfill().await?, 1);
    drain(&fx).await?;
    assert_eq!(count(&fx, "backfilled").await?, 1);
    Ok(())
}

#[tokio::test]
async fn at_most_one_indexing_job_waits_at_a_time() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let queue = SearchQueue::new(fx.store.clone(), fx.jobs.clone());
    assert!(
        !queue.enqueue_if_dirty().await?,
        "nothing marked, nothing to queue"
    );

    fx.store.create_plan(new_plan("First")).await?;
    assert!(queue.enqueue_if_dirty().await?);
    fx.store.create_plan(new_plan("Second")).await?;
    assert!(
        !queue.enqueue_if_dirty().await?,
        "the waiting job will see both"
    );

    // Once it is claimed, a later write needs a new one.
    let lease = fx
        .jobs
        .claim("w")
        .await?
        .ok_or_else(|| anyhow::anyhow!("no job"))?;
    assert_eq!(lease.job.kind, SEARCH_INDEX);
    fx.store.create_plan(new_plan("Third")).await?;
    assert!(queue.enqueue_if_dirty().await?);
    Ok(())
}

#[tokio::test]
async fn markdown_is_indexed_as_its_words_and_snippets_show_no_syntax() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let plan = fx.store.create_plan(new_plan("Retry work")).await?;
    fx.store
        .create_task(NewTask {
            description: Some(
                "Fix the **retry** loop in `ot-jobs`.\n\n| a | b |\n|---|---|\n| one | two |"
                    .to_owned(),
            ),
            ..NewTask::new(plan.id, "Harden the runner")
        })
        .await?;
    fx.store
        .create_note(NewNote {
            content: "# Observatory log\n\nSaw a *comet* tonight.".to_owned(),
            ..NewNote::default()
        })
        .await?;
    drain(&fx).await?;

    for query in ["retry", "ot-jobs", "jobs"] {
        let hits = fx
            .search
            .query(query, 10, &[SearchSource::Task], false, false)
            .await?
            .hits;
        assert_eq!(hits.len(), 1, "{query:?} inside bold or code still matches");
        let snippet = &hits[0].snippet;
        for syntax in ["**", "`", "|", "---"] {
            assert!(!snippet.contains(syntax), "{syntax:?} in {snippet:?}");
        }
    }

    let hits = fx
        .search
        .query("comet", 10, &[SearchSource::Note], false, false)
        .await?
        .hits;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "Observatory log");
    assert!(!hits[0].snippet.contains('*'), "{:?}", hits[0].snippet);
    Ok(())
}

#[tokio::test]
async fn an_index_built_with_older_text_is_reindexed_once() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let plan = fx.store.create_plan(new_plan("Retry work")).await?;
    let task = fx
        .store
        .create_task(NewTask {
            description: Some("Fix the **retry** loop in `ot-jobs`.".to_owned()),
            ..NewTask::new(plan.id, "Harden the runner")
        })
        .await?;
    drain(&fx).await?;

    // What an index from before plain text holds: the raw Markdown, and no version.
    let index = Index::open(fx.store.pool().clone()).await?;
    let id = task.id.to_string();
    let mut held = index
        .get(SearchSource::Task, &id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("not indexed"))?
        .entity;
    held.body = "Fix the **retry** loop in `ot-jobs`.\n\nPlan: Retry work".to_owned();
    index.upsert(&held, None).await?;
    index.set_text_version(0).await?;

    assert_eq!(fx.search.backfill().await?, 2, "every entity, once");
    assert_eq!(index.text_version().await?, TEXT_VERSION);
    drain(&fx).await?;
    let body = index
        .get(SearchSource::Task, &id)
        .await?
        .map(|indexed| indexed.entity.body);
    assert_eq!(
        body.as_deref(),
        Some("Fix the retry loop in ot-jobs.\nPlan: Retry work")
    );
    assert_eq!(fx.search.backfill().await?, 0, "and never again");
    Ok(())
}

fn new_chat(title: &str) -> NewChat {
    NewChat {
        id: None,
        title: title.to_owned(),
        title_set_by_user: true,
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: Vec::new(),
    }
}

async fn chat_with_reply(
    fx: &Fixture,
    title: &str,
    prompt: &str,
    reply: &str,
) -> anyhow::Result<ot_store::domain::Chat> {
    let chat = fx.store.create_chat(new_chat(title)).await?;
    let turn = fx
        .store
        .append_turn(NewChatTurn {
            chat_id: chat.id,
            prompt: prompt.to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: true,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    fx.store.start_chat_turn(turn.id).await?;
    fx.store
        .append_chat_event(
            chat.id,
            Some(turn.id),
            "text",
            &serde_json::json!({ "text": reply }),
        )
        .await?;
    fx.store
        .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
        .await?;
    Ok(chat)
}

#[tokio::test]
async fn a_chat_is_indexed_by_title_and_text_and_leaves_with_its_deletion() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let chat = chat_with_reply(
        &fx,
        "Orbit planning",
        "how do satellites stay up",
        "Satellites fall around the planet endlessly.",
    )
    .await?;
    assert_eq!(drain(&fx).await?, 1);
    let only = [SearchSource::Chat];
    for word in ["orbit", "satellites", "endlessly"] {
        let results = fx.search.query(word, 10, &only, false, false).await?;
        assert_eq!(results.hits.len(), 1, "{word}");
        assert_eq!(results.hits[0].source, SearchSource::Chat);
        assert_eq!(results.hits[0].id, chat.id.to_string());
        assert_eq!(results.hits[0].plan_id, None);
        assert_eq!(results.hits[0].title, "Orbit planning");
    }
    assert_eq!(
        count(&fx, "endlessly").await?,
        1,
        "no filter includes chats"
    );

    // A new title replaces the old one.
    fx.store.rename_chat(chat.id, "Gravity wells").await?;
    drain(&fx).await?;
    assert_eq!(count(&fx, "orbit").await?, 0);
    assert_eq!(count(&fx, "gravity").await?, 1);

    // Settled chats stay searchable; archiving removes a chat and unarchiving brings it back.
    fx.store
        .settle_chat(chat.id, ot_store::domain::ChatSettledBy::User)
        .await?;
    assert_eq!(drain(&fx).await?, 0);
    assert_eq!(count(&fx, "endlessly").await?, 1);
    fx.store.archive_chat(chat.id).await?;
    drain(&fx).await?;
    assert_eq!(count(&fx, "endlessly").await?, 0);
    fx.store.unarchive_chat(chat.id).await?;
    drain(&fx).await?;
    assert_eq!(count(&fx, "endlessly").await?, 1);
    // A soft delete removes, a restore brings back.
    fx.store.delete_chat(chat.id).await?;
    assert_eq!(drain(&fx).await?, 1);
    assert_eq!(count(&fx, "endlessly").await?, 0);
    fx.store.restore_chat(chat.id).await?;
    drain(&fx).await?;
    assert_eq!(count(&fx, "endlessly").await?, 1);
    Ok(())
}

#[tokio::test]
async fn the_backfill_marks_existing_chats_and_drops_deleted_ones() -> anyhow::Result<()> {
    let fx = fixture().await?;
    chat_with_reply(&fx, "Kept", "one", "kestrel").await?;
    let gone = chat_with_reply(&fx, "Gone", "two", "kingfisher").await?;
    // The migration marks existing chats; here, a database whose marks were lost.
    for mark in fx.store.search_dirty_batch(100).await? {
        fx.store.clear_search_dirty(&mark).await?;
    }
    assert_eq!(count(&fx, "kestrel").await?, 0);
    assert_eq!(fx.search.backfill().await?, 2);
    drain(&fx).await?;
    assert_eq!(count(&fx, "kestrel").await?, 1);
    assert_eq!(count(&fx, "kingfisher").await?, 1);
    assert_eq!(fx.search.backfill().await?, 0);

    // Deleted while the marks were lost: the backfill removes it from the index.
    fx.store.delete_chat(gone.id).await?;
    for mark in fx.store.search_dirty_batch(100).await? {
        fx.store.clear_search_dirty(&mark).await?;
    }
    assert_eq!(fx.search.backfill().await?, 1);
    drain(&fx).await?;
    assert_eq!(count(&fx, "kingfisher").await?, 0);
    assert_eq!(count(&fx, "kestrel").await?, 1);
    Ok(())
}

async fn context_item(
    fx: &Fixture,
    project_id: ProjectId,
    kind: ContextKind,
    title: &str,
    source: NewContextSource,
) -> anyhow::Result<ContextItem> {
    Ok(fx
        .store
        .create_context_item(NewContextItem {
            owner: project_id.into(),
            kind,
            title: title.to_owned(),
            source,
            feeds_plans: true,
        })
        .await?)
}

#[tokio::test]
async fn context_items_are_found_by_their_text_and_name_their_project() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let project = fx
        .store
        .create_project(NewProject {
            name: "Observatory".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project
        .id;
    let repository = fx
        .store
        .register_repository(NewRepository {
            name: "telescope".to_owned(),
            ..NewRepository::default()
        })
        .await?
        .id;
    let chat = fx.store.create_chat(new_chat("Chat")).await?;

    let spec = context_item(
        &fx,
        project,
        ContextKind::Spec,
        "Mirror",
        NewContextSource::Authored {
            body: "Polish the **parabola** to `nanometres`.".to_owned(),
        },
    )
    .await?;
    let url = context_item(
        &fx,
        project,
        ContextKind::Design,
        "Dome",
        NewContextSource::Url {
            url: "https://example.com/dome".to_owned(),
        },
    )
    .await?;
    let thread = context_item(
        &fx,
        project,
        ContextKind::Thread,
        "Budget",
        NewContextSource::Thread { chat_id: chat.id },
    )
    .await?;
    let file = context_item(
        &fx,
        project,
        ContextKind::Spec,
        "Mount",
        NewContextSource::RepoFile {
            repository_id: repository,
            path: "docs/__azimuth__.md".to_owned(),
        },
    )
    .await?;
    drain(&fx).await?;

    // What is fetched or summarized later is indexed when it arrives.
    fx.store
        .set_context_snapshot(url.id, "https://example.com/dome", "Geodesic shutters")
        .await?;
    fx.store
        .update_context_item(
            thread.id,
            ContextItemPatch {
                summary: Patch::Set("Settled on **sixpence**.".to_owned()),
                ..ContextItemPatch::default()
            },
        )
        .await?;
    assert_eq!(drain(&fx).await?, 2);

    let only = [SearchSource::Context];
    for (word, item) in [
        ("parabola", &spec),
        ("geodesic", &url),
        ("sixpence", &thread),
        ("azimuth", &file),
        ("mount", &file),
    ] {
        for sources in [&only[..], &[]] {
            let hits = fx.search.query(word, 10, sources, false, false).await?.hits;
            assert_eq!(hits.len(), 1, "{word}");
            let hit = &hits[0];
            assert_eq!(hit.source, SearchSource::Context);
            assert_eq!(hit.id, item.id.to_string(), "{word}");
            assert_eq!(hit.title, item.title);
            assert_eq!(hit.project_id, Some(project));
            assert_eq!((hit.plan_id, hit.task_id), (None, None));
        }
    }
    let snippet = |hits: Vec<ot_store::domain::SearchHit>| hits[0].snippet.clone();
    let hits = fx
        .search
        .query("parabola", 10, &only, false, false)
        .await?
        .hits;
    assert_eq!(snippet(hits), "Polish the parabola to nanometres.");
    let hits = fx
        .search
        .query("azimuth", 10, &only, false, false)
        .await?
        .hits;
    assert_eq!(snippet(hits), "docs/__azimuth__.md");
    assert_eq!(fx.search.backfill().await?, 0);

    // A deleted item leaves the index, and a deleted project takes its items with it.
    fx.store.delete_context_item(spec.id).await?;
    assert_eq!(drain(&fx).await?, 1);
    assert_eq!(count(&fx, "parabola").await?, 0);
    fx.store.delete_project(project).await?;
    drain(&fx).await?;
    for word in ["geodesic", "sixpence", "azimuth"] {
        assert_eq!(count(&fx, word).await?, 0, "{word}");
    }
    Ok(())
}

#[derive(Debug)]
struct FakeModel;

impl Encode for FakeModel {
    fn query(&self, _: &str) -> Result<Vec<f32>, EmbedError> {
        Ok(vec![1.0; DIMS])
    }

    fn document(&self, _: &str) -> Result<Vec<f32>, EmbedError> {
        Ok(vec![1.0; DIMS])
    }
}

/// A query never waits for a model that is not loaded, and the model it starts loading gives the
/// next query its vectors.
#[tokio::test]
async fn a_query_with_a_cold_model_is_lexical_at_once_then_hybrid() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.store.create_plan(new_plan("Quasar survey")).await?;
    // Indexed with no model, so the drain loads nothing.
    drain(&fx).await?;

    let model = tempfile::tempdir()?;
    for file in MODEL_FILES {
        let path = model.path().join(file.path);
        std::fs::create_dir_all(path.parent().expect("a parent"))?;
        std::fs::write(path, b"fake")?;
    }
    // The load blocks until the test lets it go.
    let (release, held) = mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let embedder = LazyEmbedder::with_loader(model.path(), Duration::from_secs(60), 1, move |_| {
        held.lock().expect("lock").recv().expect("released");
        Ok(Arc::new(FakeModel) as Arc<dyn Encode>)
    });
    let search = Search::with_embedder(fx.store.clone(), embedder).await?;

    for _ in 0..2 {
        let cold = search.query("quasar", 10, &[], false, false).await?;
        assert_eq!(cold.mode, SearchMode::Lexical);
        assert!(cold.model_loading);
        assert_eq!(
            cold.reason.as_deref(),
            Some("the embedding model is loading")
        );
        assert_eq!(cold.hits.len(), 1, "the keyword hits are all there");
    }
    assert!(!search.model_loaded());

    release.send(())?;
    // Waiting for the model joins the load already under way: the loader is never run again.
    let waited = search.query("quasar", 10, &[], false, true).await?;
    assert_eq!(waited.mode, SearchMode::Hybrid);
    let warm = search.query("quasar", 10, &[], false, false).await?;
    assert_eq!((warm.mode, warm.model_loading), (SearchMode::Hybrid, false));
    Ok(())
}

#[tokio::test]
async fn a_chat_is_found_by_its_branch_and_pull_request_and_the_hit_says_which()
-> anyhow::Result<()> {
    use ot_store::domain::{CheckoutKind, NewCheckout};

    let fx = fixture().await?;
    let repository = fx
        .store
        .register_repository(NewRepository {
            name: "apex".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = fx
        .store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: ot_platform::abs!("/w/apex").to_owned(),
            branch: Some("feat/quasar-filter".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let chat = fx
        .store
        .create_chat(NewChat {
            targets: vec![checkout.id],
            ..new_chat("Orbit planning")
        })
        .await?;
    drain(&fx).await?;
    let only = [SearchSource::Chat];
    let hit = |query: &'static str| {
        let search = fx.search.clone();
        async move {
            let mut hits = search.query(query, 10, &only, false, false).await?.hits;
            anyhow::Ok((hits.len() == 1).then(|| hits.remove(0)))
        }
    };
    let found = hit("quasar").await?.expect("found by its branch");
    assert_eq!(found.id, chat.id.to_string());
    assert_eq!(found.matched.as_deref(), Some("feat/quasar-filter"));
    assert!(hit("#4321").await?.is_none());

    // A pull request is found once the index catches up.
    fx.store
        .upsert_chat_pull_request(
            chat.id,
            repository.id,
            "https://github.com/acme/apex/pull/4321",
            Some(4321),
        )
        .await?;
    assert_eq!(drain(&fx).await?, 1);
    let found = hit("#4321").await?.expect("found by its pull request");
    assert_eq!(found.matched.as_deref(), Some("#4321"));
    // A hit by its title names no field.
    let found = hit("orbit").await?.expect("found by its title");
    assert_eq!(found.matched, None);
    Ok(())
}
