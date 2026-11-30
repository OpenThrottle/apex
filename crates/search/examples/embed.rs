//! `cargo run -p ot-search --release --example embed -- "some text"`: print the first dimensions
//! of a query embedding and how long loading and embedding took. Also the binary-size probe for
//! the embedding runtime.

use std::path::PathBuf;
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let text = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "hello".to_owned());
    let home = PathBuf::from(std::env::var("HOME")?);
    let start = Instant::now();
    let embedder = ot_search::Embedder::load(&ot_search::default_model_dir(&home))?;
    let loaded = start.elapsed();
    let start = Instant::now();
    let vector = embedder.query(&text)?;
    println!(
        "loaded in {loaded:.1?}, embedded in {:.1?}: {:?}…",
        start.elapsed(),
        &vector[..4]
    );
    Ok(())
}
