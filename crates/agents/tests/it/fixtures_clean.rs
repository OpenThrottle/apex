//! Every committed recording, for every backend, passes the recorder's own leak check and loads.

use std::path::Path;

use ot_agents::record::sanitize::find_leaks;
use ot_agents::replay::Recording;

#[test]
fn every_recording_is_clean_and_loads() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays");
    let mut count = 0;
    for backend in [
        "claude",
        "codex",
        "antigravity",
        "cursor",
        "grok",
        "opencode",
        "copilot",
        "pi",
        "goose",
        "cline",
        "hermes",
        "local",
    ] {
        for entry in std::fs::read_dir(root.join(backend))? {
            let path = entry?.path();
            if path.extension().is_none_or(|e| e != "ndjson") {
                continue;
            }
            let text = std::fs::read_to_string(&path)?;
            let leaks = find_leaks(&text, std::iter::empty());
            anyhow::ensure!(leaks.is_empty(), "{}: {leaks:?}", path.display());
            let recording = Recording::load(&path)?;
            anyhow::ensure!(recording.header.backend == backend, "{}", path.display());
            anyhow::ensure!(!recording.argv.is_empty(), "{}", path.display());
            count += 1;
        }
    }
    anyhow::ensure!(
        count >= 174,
        "expected 29 + 17 + 15 + 15 + 16 + 16 + 15 + 15 + 10 + 10 + 11 + 5 recordings, found {count}"
    );
    Ok(())
}
