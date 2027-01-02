//! The embedder, loaded when first needed and dropped when it has not been for a while.
//!
//! The model is about 357 MB resident and takes about 0.8 s to load, so a daemon that only
//! occasionally indexes or searches should not hold it. [`LazyEmbedder`] loads it on the first
//! call and a background timer drops it once nothing has used it for `idle`; the next call loads
//! it again. If the model files are missing the calls fail with [`Unavailable`], which callers turn
//! into lexical-only search and indexing, not into an error.

use ot_trace::Ending;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tracing::Instrument as _;
use tracing::field::Empty;

use crate::{EmbedError, Embedder, use_threads};

/// Why there are no vectors.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Unavailable {
    #[error("embedding model not found in {0}")]
    Missing(String),
    #[error("embedding model could not be loaded: {0}")]
    Load(String),
    #[error("embedding failed: {0}")]
    Run(String),
}

/// What the lazy wrapper needs from a model: [`Embedder`], or a fake in tests.
pub trait Encode: std::fmt::Debug + Send + Sync + 'static {
    fn query(&self, text: &str) -> Result<Vec<f32>, EmbedError>;
    fn document(&self, text: &str) -> Result<Vec<f32>, EmbedError>;
}

impl Encode for Embedder {
    fn query(&self, text: &str) -> Result<Vec<f32>, EmbedError> {
        Self::query(self, text)
    }

    fn document(&self, text: &str) -> Result<Vec<f32>, EmbedError> {
        Self::document(self, text)
    }
}

/// Loads the model from its folder; the real one is [`Embedder::load`].
type LoadFn = dyn Fn(&Path) -> Result<Arc<dyn Encode>, EmbedError> + Send + Sync;

#[derive(Clone)]
struct Loader(Arc<LoadFn>);

impl std::fmt::Debug for Loader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Loader")
    }
}

/// A snapshot of the model cache and the embedder, for `ot doctor`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelStatus {
    pub dir: PathBuf,
    /// Every file the model needs is in `dir`.
    pub present: bool,
    /// Total size of those files, in bytes; 0 when any is missing.
    pub size_bytes: u64,
    /// The embedder is in memory right now.
    pub loaded: bool,
    /// How long without use before it is dropped.
    pub idle: Duration,
}

/// One file of the model: where it lives relative to the model's folder, and what it must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinnedFile {
    /// Relative to the model's folder, and to the source's base URL.
    pub path: &'static str,
    /// Exact size in bytes.
    pub size: u64,
    /// Lower-case hex SHA-256 of the contents.
    pub sha256: &'static str,
}

/// The Hugging Face repository the model comes from.
pub const MODEL_REPO: &str = "nomic-ai/nomic-embed-text-v1.5";

/// The pinned revision of [`MODEL_REPO`] the checksums below belong to.
pub const MODEL_REVISION: &str = "e9b6763023c676ca8431644204f50c2b100d9aab";

/// What the model needs, relative to its folder, with the size and checksum each file must have.
/// The single list: presence checks and `model.fetch` both read it.
pub const FILES: [PinnedFile; 2] = [
    PinnedFile {
        path: "onnx/model_quantized.onnx",
        size: 137_296_292,
        sha256: "b4342336debaea79de872370664b0aaeb67dea4605513d00ee236ea871a81f27",
    },
    PinnedFile {
        path: "tokenizer.json",
        size: 711_396,
        sha256: "d241a60d5e8f04cc1b2b3e9ef7a4921b27bf526d9f6050ab90f9267a1f9e5c66",
    },
];

/// The default base URL files are requested under: `<base>/<path>`.
#[must_use]
pub fn default_model_url() -> String {
    format!("https://huggingface.co/{MODEL_REPO}/resolve/{MODEL_REVISION}")
}

#[derive(Debug)]
struct State {
    embedder: Option<Arc<dyn Encode>>,
    last_used: Instant,
    /// Whether a timer task is running that will drop the embedder.
    sweeping: bool,
}

#[derive(Debug)]
struct Shared {
    dir: PathBuf,
    idle: Duration,
    threads: usize,
    loader: Loader,
    /// Held while loading, so concurrent first callers load the model once.
    loading: tokio::sync::Mutex<()>,
    state: Mutex<State>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A lazily loaded, idle-dropped [`Embedder`]. Cheap to clone.
#[derive(Clone, Debug)]
pub struct LazyEmbedder {
    shared: Arc<Shared>,
}

impl LazyEmbedder {
    /// An embedder over the model in `dir`, dropped after `idle` without use, running inference on
    /// `threads` threads (v1's measurements: 4 is the knee).
    #[must_use]
    pub fn new(dir: &Path, idle: Duration, threads: usize) -> Self {
        Self::with_loader(dir, idle, threads, |dir| {
            Ok(Arc::new(Embedder::load(dir)?) as Arc<dyn Encode>)
        })
    }

    /// [`LazyEmbedder::new`] with a custom loader, so tests can use a small fake model.
    #[must_use]
    pub fn with_loader(
        dir: &Path,
        idle: Duration,
        threads: usize,
        loader: impl Fn(&Path) -> Result<Arc<dyn Encode>, EmbedError> + Send + Sync + 'static,
    ) -> Self {
        let loader = Loader(Arc::new(loader));
        Self {
            shared: Arc::new(Shared {
                dir: dir.to_owned(),
                idle,
                threads,
                loader,
                loading: tokio::sync::Mutex::new(()),
                state: Mutex::new(State {
                    embedder: None,
                    last_used: Instant::now(),
                    sweeping: false,
                }),
            }),
        }
    }

    /// Whether the model is in memory right now.
    #[must_use]
    pub fn is_loaded(&self) -> bool {
        self.shared.state().embedder.is_some()
    }

    /// The model cache and the embedder's state, without loading anything.
    #[must_use]
    pub fn status(&self) -> ModelStatus {
        let sizes: Option<Vec<u64>> = FILES
            .iter()
            .map(|file| {
                std::fs::metadata(self.shared.dir.join(file.path))
                    .ok()
                    .filter(std::fs::Metadata::is_file)
                    .map(|meta| meta.len())
            })
            .collect();
        ModelStatus {
            dir: self.shared.dir.clone(),
            present: sizes.is_some(),
            size_bytes: sizes.map_or(0, |sizes| sizes.iter().sum()),
            loaded: self.is_loaded(),
            idle: self.shared.idle,
        }
    }

    /// Whether the model's files are there, without loading it.
    pub fn check(&self) -> Result<(), Unavailable> {
        if FILES
            .iter()
            .all(|file| self.shared.dir.join(file.path).is_file())
        {
            Ok(())
        } else {
            Err(Unavailable::Missing(self.shared.dir.display().to_string()))
        }
    }

    fn loaded(&self) -> Option<Arc<dyn Encode>> {
        let mut state = self.shared.state();
        let embedder = state.embedder.clone()?;
        state.last_used = Instant::now();
        Some(embedder)
    }

    fn touch(&self) {
        self.shared.state().last_used = Instant::now();
    }

    /// The loaded model, loading it first if need be.
    pub async fn get(&self) -> Result<Arc<dyn Encode>, Unavailable> {
        if let Some(embedder) = self.loaded() {
            return Ok(embedder);
        }
        self.check()?;
        let _loading = self.shared.loading.lock().await;
        if let Some(embedder) = self.loaded() {
            return Ok(embedder);
        }
        let (dir, threads) = (self.shared.dir.clone(), self.shared.threads);
        let loader = self.shared.loader.clone();
        let started = Instant::now();
        let embedder = traced("load", async {
            tokio::task::spawn_blocking(move || {
                use_threads(threads);
                (loader.0)(&dir)
            })
            .await
            .map_err(|err| Unavailable::Load(err.to_string()))?
            .map_err(|err| Unavailable::Load(err.to_string()))
        })
        .await?;
        tracing::info!(took = ?started.elapsed(), "embedding model loaded");
        let spawn_sweeper = {
            let mut state = self.shared.state();
            state.embedder = Some(Arc::clone(&embedder));
            state.last_used = Instant::now();
            !std::mem::replace(&mut state.sweeping, true)
        };
        if spawn_sweeper {
            tokio::spawn(sweep(Arc::clone(&self.shared)));
        }
        Ok(embedder)
    }

    /// Whether the model is in memory, without waiting for it: when it is not, start loading it in
    /// the background. Counts as a use, so a loaded model stays for the call that follows.
    pub fn ready(&self) -> Result<bool, Unavailable> {
        if self.loaded().is_some() {
            return Ok(true);
        }
        self.check()?;
        // A load in progress holds the lock, and one is enough.
        if self.shared.loading.try_lock().is_ok() {
            let this = self.clone();
            tokio::spawn(async move {
                if let Err(why) = this.get().await {
                    tracing::warn!(%why, "loading the embedding model in the background failed");
                }
            });
        }
        Ok(false)
    }

    /// Embed a search query.
    pub async fn query(&self, text: &str) -> Result<Vec<f32>, Unavailable> {
        traced("query", self.embed_query(text)).await
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>, Unavailable> {
        let embedder = self.get().await?;
        let text = text.to_owned();
        let vector = tokio::task::spawn_blocking(move || embedder.query(&text))
            .await
            .map_err(|err| Unavailable::Run(err.to_string()))?
            .map_err(|err| Unavailable::Run(err.to_string()));
        self.touch();
        vector
    }

    /// Embed documents for storage, one vector per text, on one blocking thread.
    pub async fn documents(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>, Unavailable> {
        traced("documents", self.embed_documents(texts)).await
    }

    async fn embed_documents(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>, Unavailable> {
        let embedder = self.get().await?;
        let vectors = tokio::task::spawn_blocking(move || {
            texts
                .iter()
                .map(|text| embedder.document(text))
                .collect::<Result<Vec<_>, _>>()
        })
        .await
        .map_err(|err| Unavailable::Run(err.to_string()))?
        .map_err(|err| Unavailable::Run(err.to_string()));
        self.touch();
        vectors
    }
}

/// Run the embedder's work `kind` in a trace span of its own.
async fn traced<T>(
    kind: &'static str,
    work: impl Future<Output = Result<T, Unavailable>>,
) -> Result<T, Unavailable> {
    let ending = Ending::new(tracing::info_span!(
        "embed",
        embed.kind = kind,
        outcome = Empty,
        error_code = Empty,
    ));
    let done = work.instrument(ending.span().clone()).await;
    match &done {
        Ok(_) => ending.ok(),
        Err(Unavailable::Missing(_)) => ending.error("missing"),
        Err(Unavailable::Load(_)) => ending.error("load"),
        Err(Unavailable::Run(_)) => ending.error("run"),
    }
    done
}

/// How long the embedder has left before it is idle, or None once it has been dropped. A model a
/// call still holds is never dropped: the timer waits for it.
fn drop_if_idle(shared: &Shared) -> Option<Duration> {
    let mut state = shared.state();
    let remaining = shared.idle.saturating_sub(state.last_used.elapsed());
    let in_use = state
        .embedder
        .as_ref()
        .is_some_and(|embedder| Arc::strong_count(embedder) > 1);
    if remaining.is_zero() && !in_use {
        state.embedder = None;
        state.sweeping = false;
        return None;
    }
    Some(remaining.max(Duration::from_millis(50)))
}

/// Drop the embedder once it has been idle for `idle` and nobody holds it, then stop.
async fn sweep(shared: Arc<Shared>) {
    while let Some(wait) = drop_if_idle(&shared) {
        tokio::time::sleep(wait).await;
    }
    tracing::info!("embedding model dropped after idling");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_missing_model_is_unavailable_with_its_folder_named() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lazy = LazyEmbedder::new(dir.path(), Duration::from_secs(60), 1);
        let reason = lazy.query("anything").await.expect_err("no model here");
        assert!(
            matches!(&reason, Unavailable::Missing(d) if d == &dir.path().display().to_string())
        );
        assert!(
            reason
                .to_string()
                .contains(&dir.path().display().to_string())
        );
        assert!(!lazy.is_loaded());
        assert_eq!(lazy.check(), Err(reason));
    }

    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct Fake;

    impl Encode for Fake {
        fn query(&self, _: &str) -> Result<Vec<f32>, EmbedError> {
            Ok(vec![1.0])
        }

        fn document(&self, _: &str) -> Result<Vec<f32>, EmbedError> {
            Ok(vec![2.0])
        }
    }

    /// A model folder with the two files present (their contents are never read) and a loader
    /// that counts its loads.
    fn fake_model(idle: Duration) -> (tempfile::TempDir, LazyEmbedder, Arc<AtomicUsize>) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("onnx")).expect("mkdir");
        std::fs::write(dir.path().join("onnx/model_quantized.onnx"), [0_u8; 10]).expect("write");
        std::fs::write(dir.path().join("tokenizer.json"), [0_u8; 5]).expect("write");
        let loads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&loads);
        let lazy = LazyEmbedder::with_loader(dir.path(), idle, 1, move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::new(Fake) as Arc<dyn Encode>)
        });
        (dir, lazy, loads)
    }

    #[tokio::test]
    async fn the_model_is_dropped_after_idling_and_reloaded_on_next_use() {
        let (_dir, lazy, loads) = fake_model(Duration::from_millis(150));
        let status = lazy.status();
        assert!(status.present && !status.loaded);
        assert_eq!(status.size_bytes, 15);
        assert_eq!(status.idle, Duration::from_millis(150));

        assert_eq!(lazy.query("a").await.expect("query"), vec![1.0]);
        assert_eq!(
            lazy.documents(vec!["b".into()]).await.expect("docs"),
            [[2.0]]
        );
        assert!(lazy.is_loaded());
        assert_eq!(loads.load(Ordering::SeqCst), 1, "loaded once, kept");

        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(!lazy.is_loaded(), "dropped once idle");
        assert!(!lazy.status().loaded);

        assert_eq!(lazy.query("again").await.expect("query"), vec![1.0]);
        assert!(lazy.is_loaded());
        assert_eq!(loads.load(Ordering::SeqCst), 2, "reloaded on next use");
    }

    #[tokio::test]
    async fn ready_answers_at_once_and_loads_the_model_once_in_the_background() {
        let (_dir, lazy, loads) = fake_model(Duration::from_secs(60));
        assert_eq!(lazy.ready(), Ok(false));
        assert_eq!(lazy.ready(), Ok(false));
        assert!(!lazy.is_loaded(), "nothing has been awaited yet");
        lazy.get().await.expect("load");
        assert_eq!(lazy.ready(), Ok(true));
        assert_eq!(
            loads.load(Ordering::SeqCst),
            1,
            "every caller shares one load"
        );

        let empty = tempfile::tempdir().expect("tempdir");
        let missing = LazyEmbedder::new(empty.path(), Duration::from_secs(60), 1);
        assert!(matches!(missing.ready(), Err(Unavailable::Missing(_))));
    }

    #[tokio::test]
    async fn use_keeps_the_model_loaded() {
        let (_dir, lazy, loads) = fake_model(Duration::from_millis(400));
        for _ in 0..5 {
            lazy.query("busy").await.expect("query");
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        assert!(lazy.is_loaded(), "calls inside the idle window keep it");
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }
}
