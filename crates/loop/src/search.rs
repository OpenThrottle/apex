//! Search in the daemon: indexing plans, tasks, notes, chats and project context items as they
//! change, and answering queries.
//!
//! Writes mark entities in `search_dirty` (triggers, same transaction as the write). A
//! `search_index` job drains the marks: for each entity it reads the current text, cuts it into
//! chunks, embeds them and replaces the entity's rows in the index; a deleted entity is removed.
//! Embedding takes 20 ms to 1 s a chunk, so it never runs inside a write. [`SearchQueue`] queues
//! the job after a write has committed, at most one waiting at a time, and [`Search`] is the job's
//! handler as well as the query side.
//!
//! The model is loaded on first use and dropped after an idle period ([`LazyEmbedder`]). Without
//! the model files, entities are indexed for full-text search only and queries are answered
//! lexically, with the reason in the result. A query that finds the model not loaded is answered
//! lexically too, at once, and starts the load: the next one gets the hybrid ranking.
//!
//! A chat is indexed by its title and its turns' text: each prompt and the agent's reply text (the
//! `text` events of the turn), oldest first, cut to the most recent 50 000 characters. Archived
//! chats are indexed, soft-deleted ones are not (marking one removes it). Migration 0040 marks a
//! chat on creation, a new title, a soft delete or restore, a hard delete, and any turn insert,
//! prompt edit, removal or status change; reply events themselves do not mark, so a running turn
//! is searchable by its prompt at once and by its reply once it settles.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use ot_jobs::{Handler, HandlerError, Job, Jobs, JobsError};
use ot_search::{
    Chunk, Entity, Hit, Index, IndexError, LazyEmbedder, TEXT_VERSION, Unavailable, chunk,
};
use ot_store::domain::{SearchHit, SearchMode, SearchResults, SearchSource};
use ot_store::{DirtyEntity, Store, StoreError};
use tokio_util::sync::CancellationToken;

/// The job kind that drains the search queue.
pub const SEARCH_INDEX: &str = "search_index";

/// Inference threads: the knee of v1's throughput measurements.
const EMBEDDER_THREADS: usize = 4;

/// The reason a search is lexical-only while the model loads.
const MODEL_LOADING: &str = "the embedding model is loading";

/// How many marked entities one pass reads.
const BATCH: i64 = 50;

/// What a search call can fail with.
#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Index(#[from] IndexError),
    #[error(transparent)]
    Jobs(#[from] JobsError),
    /// Entities that could not be indexed; they stay marked.
    #[error("{count} entities could not be indexed, for instance {example}")]
    Failed { count: usize, example: String },
}

/// Queueing the indexing job.
#[derive(Clone, Debug)]
pub struct SearchQueue {
    store: Store,
    jobs: Jobs,
}

impl SearchQueue {
    #[must_use]
    pub const fn new(store: Store, jobs: Jobs) -> Self {
        Self { store, jobs }
    }

    /// Queue a `search_index` job if anything is marked and none is already waiting (a waiting one
    /// will see the marks). Returns whether it queued one.
    pub async fn enqueue_if_dirty(&self) -> Result<bool, SearchError> {
        if self.store.search_dirty_count().await? == 0 || self.jobs.has_queued(SEARCH_INDEX).await?
        {
            return Ok(false);
        }
        self.jobs
            .enqueue(SEARCH_INDEX, &serde_json::json!({}))
            .await?;
        Ok(true)
    }
}

/// The index, its embedder and the store it is built from. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Search {
    store: Store,
    index: Index,
    embedder: LazyEmbedder,
}

impl Search {
    /// Open the index tables in the store's database. `model_dir` holds the embedding model (it
    /// need not exist); the model is dropped after `idle` without use.
    pub async fn open(store: Store, model_dir: &Path, idle: Duration) -> Result<Self, SearchError> {
        let embedder = LazyEmbedder::new(model_dir, idle, EMBEDDER_THREADS);
        Self::with_embedder(store, embedder).await
    }

    /// [`Search::open`] with a given embedder, so tests can use a small fake model.
    pub async fn with_embedder(store: Store, embedder: LazyEmbedder) -> Result<Self, SearchError> {
        let index = Index::open(store.pool().clone()).await?;
        Ok(Self {
            store,
            index,
            embedder,
        })
    }

    /// The model cache and whether the embedder is loaded, for `ot doctor`.
    #[must_use]
    pub fn model_status(&self) -> ot_search::ModelStatus {
        self.embedder.status()
    }

    /// Whether the embedding model is in memory right now.
    #[must_use]
    pub fn model_loaded(&self) -> bool {
        self.embedder.is_loaded()
    }

    /// Search `sources` (empty: all) for `text`: v1's hybrid when the model is available, else
    /// lexical only, with the reason. The model takes seconds to load, so unless `wait_for_model`,
    /// a query that finds it not loaded is answered lexically while it loads in the background.
    /// Archived chats are left out unless `include_archived`.
    pub async fn query(
        &self,
        text: &str,
        limit: usize,
        sources: &[SearchSource],
        include_archived: bool,
        wait_for_model: bool,
    ) -> Result<SearchResults, SearchError> {
        let model_loading = !wait_for_model && self.embedder.ready() == Ok(false);
        let (vector, reason) = if model_loading {
            (None, Some(MODEL_LOADING.to_owned()))
        } else {
            match self.embedder.query(text).await {
                Ok(vector) => (Some(vector), None),
                Err(why) => (None, Some(why.to_string())),
            }
        };
        if let Some(reason) = &reason {
            tracing::debug!(%reason, "searching without vectors");
        }
        let hits = self
            .index
            .search(text, vector.as_deref(), sources, include_archived, limit)
            .await?;
        let mut hits: Vec<SearchHit> = hits.into_iter().map(wire_hit).collect();
        self.name_matched_fields(text, &mut hits).await?;
        Ok(SearchResults {
            mode: if vector.is_some() {
                SearchMode::Hybrid
            } else {
                SearchMode::Lexical
            },
            reason,
            model_loading,
            hits,
        })
    }

    /// Set `matched` on each chat hit that `text` found by its branch, a pull request or its
    /// project rather than its title (OT plan 01a29ab9).
    async fn name_matched_fields(
        &self,
        text: &str,
        hits: &mut [SearchHit],
    ) -> Result<(), SearchError> {
        let chats: Vec<String> = hits
            .iter()
            .filter(|hit| hit.source == SearchSource::Chat)
            .map(|hit| hit.id.clone())
            .collect();
        let fields = self.store.chat_find_fields(&chats).await?;
        for hit in hits {
            if hit.source == SearchSource::Chat
                && let Some(fields) = fields.get(&hit.id)
            {
                hit.matched = fields.matched(&hit.title, text);
            }
        }
        Ok(())
    }

    /// Mark dirty every entity the index lacks or holds without vectors (when the model is there
    /// to give them), and every indexed entity that no longer exists. For a database that was
    /// written before indexing, or whose index was lost. When the index was built with an older
    /// [`TEXT_VERSION`], every entity is marked, once: the marks outlive a restart, and an entity
    /// whose text did not change costs a read, not a re-embed. Returns how many it marked.
    pub async fn backfill(&self) -> Result<usize, SearchError> {
        let model = self.embedder.check().is_ok();
        let version = self.index.text_version().await?;
        let stale = version < TEXT_VERSION;
        let mut marks = Vec::new();
        for source in SearchSource::ALL {
            let existing: HashSet<String> = self
                .store
                .search_entity_ids(source)
                .await?
                .into_iter()
                .collect();
            let indexed: HashMap<String, bool> =
                self.index.indexed(source).await?.into_iter().collect();
            for id in &existing {
                let current = match indexed.get(id) {
                    None => false,
                    Some(&embedded) => !stale && (embedded || !model),
                };
                if !current {
                    marks.push((source, id.clone()));
                }
            }
            marks.extend(
                indexed
                    .into_keys()
                    .filter(|id| !existing.contains(id))
                    .map(|id| (source, id)),
            );
        }
        self.store.mark_search_dirty(&marks).await?;
        if stale {
            tracing::info!(
                from = version,
                to = TEXT_VERSION,
                marked = marks.len(),
                "the indexed text changed: re-indexing every entity"
            );
            self.index.set_text_version(TEXT_VERSION).await?;
        }
        Ok(marks.len())
    }

    /// Index every marked entity, until none is left or `cancel` fires. Returns how many it
    /// indexed or removed. An entity that fails stays marked and does not stop the others; the
    /// failures are reported together at the end.
    pub async fn drain(&self, cancel: &CancellationToken) -> Result<usize, SearchError> {
        let mut done = 0;
        let mut failed: HashSet<(SearchSource, String)> = HashSet::new();
        let mut warned = false;
        while !cancel.is_cancelled() {
            let limit = BATCH + i64::try_from(failed.len()).unwrap_or(0);
            let batch: Vec<DirtyEntity> = self
                .store
                .search_dirty_batch(limit)
                .await?
                .into_iter()
                .filter(|entity| !failed.contains(&(entity.source, entity.id.clone())))
                .collect();
            if batch.is_empty() {
                break;
            }
            for entity in batch {
                if cancel.is_cancelled() {
                    break;
                }
                match self.index_one(&entity, &mut warned).await {
                    Ok(()) => done += 1,
                    Err(err) => {
                        tracing::warn!(source = %entity.source, id = %entity.id, %err, "indexing failed");
                        failed.insert((entity.source, entity.id));
                    }
                }
            }
        }
        if let Some((source, id)) = failed.iter().next() {
            return Err(SearchError::Failed {
                count: failed.len(),
                example: format!("{source} {id}"),
            });
        }
        Ok(done)
    }

    async fn index_one(&self, marked: &DirtyEntity, warned: &mut bool) -> Result<(), SearchError> {
        let Some(text) = self.store.search_text(marked.source, &marked.id).await? else {
            self.index.remove(marked.source, &marked.id).await?;
            return Ok(self.store.clear_search_dirty(marked).await?);
        };
        let entity = Entity {
            archived: text.archived,
            ..Entity::from_markdown(
                text.source,
                text.id,
                text.plan_id,
                text.task_id,
                text.project_id,
                text.title,
                &text.body,
            )
        };
        let mut kept: HashMap<String, Vec<f32>> = HashMap::new();
        if let Some(held) = self.index.get(entity.source, &entity.id).await? {
            // Same text, and nothing more the model could add: a tag rewrite, a status change.
            if held.entity == entity && (held.embedded || self.embedder.check().is_err()) {
                return Ok(self.store.clear_search_dirty(marked).await?);
            }
            if held.embedded {
                kept = self
                    .index
                    .chunks(entity.source, &entity.id)
                    .await?
                    .into_iter()
                    .map(|chunk| (chunk.text, chunk.vector))
                    .collect();
            }
        }
        let pieces = chunk(&entity.embedding_text());
        let chunks = self.embed_changed(pieces, kept, warned).await;
        self.index.upsert(&entity, chunks.as_deref()).await?;
        Ok(self.store.clear_search_dirty(marked).await?)
    }

    /// Embed the `pieces` whose text is not already in `kept` (from the entity's last indexing) and
    /// reuse the vectors of the rest: a chat that gained a turn embeds its newest section, not the
    /// whole thread. None, as [`Self::embed`], when there is no model for what is new.
    async fn embed_changed(
        &self,
        pieces: Vec<String>,
        kept: HashMap<String, Vec<f32>>,
        warned: &mut bool,
    ) -> Option<Vec<Chunk>> {
        let mut fresh: Vec<String> = pieces
            .iter()
            .filter(|piece| !kept.contains_key(*piece))
            .cloned()
            .collect();
        fresh.dedup();
        let embedded: HashMap<String, Vec<f32>> = self
            .embed(fresh, warned)
            .await?
            .into_iter()
            .map(|chunk| (chunk.text, chunk.vector))
            .collect();
        pieces
            .into_iter()
            .map(|text| {
                let vector = kept.get(&text).or_else(|| embedded.get(&text)).cloned()?;
                Some(Chunk { text, vector })
            })
            .collect()
    }

    /// Embed `pieces`, or None, logging why once per pass, when there is no model.
    async fn embed(&self, pieces: Vec<String>, warned: &mut bool) -> Option<Vec<Chunk>> {
        if pieces.is_empty() {
            return Some(Vec::new());
        }
        match self.embedder.documents(pieces.clone()).await {
            Ok(vectors) => Some(
                pieces
                    .into_iter()
                    .zip(vectors)
                    .map(|(text, vector)| Chunk { text, vector })
                    .collect(),
            ),
            Err(why) => {
                if !std::mem::replace(warned, true) {
                    match why {
                        Unavailable::Missing(_) => {
                            tracing::info!(%why, "indexing for full-text search only");
                        }
                        _ => tracing::warn!(%why, "indexing for full-text search only"),
                    }
                }
                None
            }
        }
    }
}

fn wire_hit(hit: Hit) -> SearchHit {
    SearchHit {
        source: hit.source,
        id: hit.id,
        plan_id: hit.plan_id.and_then(|id| id.parse().ok()),
        task_id: hit.task_id.and_then(|id| id.parse().ok()),
        project_id: hit.project_id.and_then(|id| id.parse().ok()),
        title: hit.title,
        snippet: hit.snippet,
        matched: None,
        archived: hit.archived,
        score: hit.fused,
        similarity: hit.similarity,
        text_rank: hit.text_rank.and_then(|rank| u32::try_from(rank).ok()),
        vector_rank: hit.vector_rank.and_then(|rank| u32::try_from(rank).ok()),
    }
}

impl Handler for Search {
    async fn handle(&self, job: Job, cancel: CancellationToken) -> Result<(), HandlerError> {
        match self.drain(&cancel).await {
            Ok(done) => {
                tracing::info!(job_id = %job.id, indexed = done, "search index drained");
                Ok(())
            }
            Err(err) => Err(HandlerError::retry(err.to_string())),
        }
    }
}
