//! The embedder, loaded when first needed and dropped when it has not been for a while.
//!
//! The model is about 357 MB resident and takes about 0.8 s to load, so a daemon that only
//! occasionally indexes or searches should not hold it. [`LazyEmbedder`] loads it on the first
//! call and a background timer drops it once nothing has used it for `idle`; the next call loads
//! it again. If the model files are missing the calls fail with [`Unavailable`], which callers turn
//! into lexical-only search and indexing, not into an error.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::{Embedder, use_threads};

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

/// What the model needs, relative to its folder.
const FILES: [&str; 2] = ["onnx/model_quantized.onnx", "tokenizer.json"];

#[derive(Debug)]
struct State {
    embedder: Option<Arc<Embedder>>,
    last_used: Instant,
    /// Whether a timer task is running that will drop the embedder.
    sweeping: bool,
}

#[derive(Debug)]
struct Shared {
    dir: PathBuf,
    idle: Duration,
    threads: usize,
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
        Self {
            shared: Arc::new(Shared {
                dir: dir.to_owned(),
                idle,
                threads,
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

    /// Whether the model's files are there, without loading it.
    pub fn check(&self) -> Result<(), Unavailable> {
        if FILES
            .iter()
            .all(|file| self.shared.dir.join(file).is_file())
        {
            Ok(())
        } else {
            Err(Unavailable::Missing(self.shared.dir.display().to_string()))
        }
    }

    fn loaded(&self) -> Option<Arc<Embedder>> {
        let mut state = self.shared.state();
        let embedder = state.embedder.clone()?;
        state.last_used = Instant::now();
        Some(embedder)
    }

    fn touch(&self) {
        self.shared.state().last_used = Instant::now();
    }

    /// The loaded model, loading it first if need be.
    pub async fn get(&self) -> Result<Arc<Embedder>, Unavailable> {
        if let Some(embedder) = self.loaded() {
            return Ok(embedder);
        }
        self.check()?;
        let _loading = self.shared.loading.lock().await;
        if let Some(embedder) = self.loaded() {
            return Ok(embedder);
        }
        let (dir, threads) = (self.shared.dir.clone(), self.shared.threads);
        let started = Instant::now();
        let embedder = tokio::task::spawn_blocking(move || {
            use_threads(threads);
            Embedder::load(&dir)
        })
        .await
        .map_err(|err| Unavailable::Load(err.to_string()))?
        .map_err(|err| Unavailable::Load(err.to_string()))?;
        tracing::info!(took = ?started.elapsed(), "embedding model loaded");
        let embedder = Arc::new(embedder);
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

    /// Embed a search query.
    pub async fn query(&self, text: &str) -> Result<Vec<f32>, Unavailable> {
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
}
