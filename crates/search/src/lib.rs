//! FTS5 and sqlite-vec hybrid search with local embeddings.
//!
//! [`Embedder`] turns text into nomic-embed-text-v1.5 vectors compatible with v1's;
//! [`LazyEmbedder`] loads it on first use and drops it after an idle period. [`Index`] keeps each
//! entity's text in an FTS5 table and its chunks' vectors in a sqlite-vec `vec0` table, in the
//! daemon's SQLite file, and answers a query the way v1 does ([`hybrid`]): the vector half ranks
//! chunks and maps them to entities, the lexical half ranks entities with BM25 (title weighted
//! 5:1) over the query's words ANDed, and the two rankings are fused per entity with reciprocal
//! rank fusion, k = 60.
//!
//! # Where brute-force vector search stops scaling
//!
//! sqlite-vec's `vec0` scans every vector for each query: exact, no index to build or keep in
//! step with writes, and linear in the corpus. Measured (`tests/it/scale.rs`, release build) a query
//! costs about 26 ms at 20 000 chunks of 768 float32 dimensions. v1's corpus is a few thousand
//! entities, so the scan is noise next to the 20 to 50 ms it takes to embed the query. It stops
//! being acceptable somewhere past 100 000 chunks: extrapolating linearly, about 130 ms and 300 MB
//! of vectors read per query. The way out is quantisation inside `vec0`, not a
//! second engine: store `int8[768]` (4x smaller, about 3x faster) or `bit[768]` (32x smaller, a
//! Hamming scan an order of magnitude faster) vectors, take the top few hundred candidates from
//! that, and rescore them against the float32 vectors kept in an ordinary column. Chunking more
//! coarsely or indexing fewer chunks per entity helps first.

mod chunk;
mod embed;
pub mod hybrid;
mod index;
mod lazy;
mod text;

pub use chunk::{CHUNK_CHARS, CHUNK_OVERLAP, SECTION_BREAK, chunk};
pub use embed::{DIMS, EmbedError, Embedder, cosine, default_model_dir, use_threads};
pub use index::{Chunk, Entity, Hit, Index, IndexError, Indexed, TEXT_VERSION};
pub use lazy::{
    Encode, FILES as MODEL_FILES, LazyEmbedder, MODEL_REPO, MODEL_REVISION, ModelStatus,
    PinnedFile, Unavailable, default_model_url,
};
pub use text::plain_text;
