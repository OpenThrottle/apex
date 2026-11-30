//! nomic-embed-text-v1.5 in-process, matching v1's local embedder step for step so the vectors are
//! comparable: the task prefix, a cap of 8191 characters then 2048 tokens, the q8 ONNX weights from
//! the shared `~/.openthrottle/models` cache (ADR-13), mean pooling over the attention mask, and L2
//! normalisation. Inference is tract: pure Rust, no ONNX Runtime binary to ship.

use std::path::{Path, PathBuf};

use tokenizers::{Tokenizer, TruncationParams};
use tract_onnx::prelude::*;

/// Vector width.
pub const DIMS: usize = 768;

/// v1's `EMBEDDING_MAX_INPUT_CHARS`: inputs are cut to this many characters before tokenizing.
const MAX_INPUT_CHARS: usize = 8191;

/// v1's `DEFAULT_EMBEDDINGS_MAX_TOKENS`.
const MAX_TOKENS: usize = 2048;

const DOCUMENT_PREFIX: &str = "search_document: ";
const QUERY_PREFIX: &str = "search_query: ";

/// What can go wrong loading or running the model.
#[derive(Debug, thiserror::Error)]
pub enum EmbedError {
    #[error("model: {0}")]
    Model(#[from] TractError),
    #[error("tokenizer: {0}")]
    Tokenizer(String),
}

type Plan = std::sync::Arc<TypedRunnableModel>;

/// The loaded model and tokenizer. Loading takes about a second; keep one.
#[derive(Debug)]
pub struct Embedder {
    plan: Plan,
    tokenizer: Tokenizer,
}

/// Where v1 keeps the model: `~/.openthrottle/models/nomic-ai/nomic-embed-text-v1.5`.
#[must_use]
pub fn default_model_dir(home: &Path) -> PathBuf {
    home.join(".openthrottle/models/nomic-ai/nomic-embed-text-v1.5")
}

impl Embedder {
    /// Load `onnx/model_quantized.onnx` and `tokenizer.json` from `dir`.
    pub fn load(dir: &Path) -> Result<Self, EmbedError> {
        let plan = tract_onnx::onnx()
            .model_for_path(dir.join("onnx/model_quantized.onnx"))?
            .into_optimized()?
            .into_runnable()?;
        let mut tokenizer = Tokenizer::from_file(dir.join("tokenizer.json"))
            .map_err(|err| EmbedError::Tokenizer(err.to_string()))?;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: MAX_TOKENS,
                ..TruncationParams::default()
            }))
            .map_err(|err| EmbedError::Tokenizer(err.to_string()))?;
        tokenizer.with_padding(None);
        Ok(Self { plan, tokenizer })
    }

    /// Embed a document for storage.
    pub fn document(&self, text: &str) -> Result<Vec<f32>, EmbedError> {
        self.embed(DOCUMENT_PREFIX, text)
    }

    /// Embed a search query.
    pub fn query(&self, text: &str) -> Result<Vec<f32>, EmbedError> {
        self.embed(QUERY_PREFIX, text)
    }

    /// One input at a time: without padding, every token is real, so the mask is all ones and
    /// batching buys little on CPU.
    fn embed(&self, prefix: &str, text: &str) -> Result<Vec<f32>, EmbedError> {
        let input: String = format!("{prefix}{text}")
            .chars()
            .take(MAX_INPUT_CHARS)
            .collect();
        let encoding = self
            .tokenizer
            .encode(input, true)
            .map_err(|err| EmbedError::Tokenizer(err.to_string()))?;
        let ids: Vec<i64> = encoding.get_ids().iter().map(|&id| i64::from(id)).collect();
        let len = ids.len();
        let tensor = |values: Vec<i64>| -> Result<TValue, EmbedError> {
            Ok(tract_ndarray::Array2::from_shape_vec((1, len), values)
                .map_err(|err| EmbedError::Model(err.into()))?
                .into_tensor()
                .into())
        };
        let outputs = self.plan.run(tvec!(
            tensor(ids)?,
            tensor(vec![0; len])?,
            tensor(vec![1; len])?,
        ))?;
        let hidden = outputs[0].to_plain_array_view::<f32>()?;
        // Mean over the sequence (every position is unmasked), then L2-normalise.
        let mut pooled = vec![0.0_f32; DIMS];
        for token in 0..len {
            for (dim, value) in pooled.iter_mut().enumerate() {
                *value += hidden[[0, token, dim]];
            }
        }
        let count = f32::from(u16::try_from(len).unwrap_or(u16::MAX));
        pooled.iter_mut().for_each(|value| *value /= count);
        let norm = pooled
            .iter()
            .map(|v| v * v)
            .sum::<f32>()
            .sqrt()
            .max(f32::EPSILON);
        pooled.iter_mut().for_each(|value| *value /= norm);
        Ok(pooled)
    }
}

/// Run model inference on `threads` threads, process-wide. One thread is tract's default.
pub fn use_threads(threads: usize) {
    use tract_linalg::multithread::{Executor, set_default_executor};
    set_default_executor(if threads > 1 {
        Executor::multithread(threads)
    } else {
        Executor::SingleThread
    });
}

/// Cosine similarity of two unit vectors.
#[must_use]
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
