//! `cargo xtask tokens`: design tokens (`crates/design-tokens/tokens.toml`) generated into CSS for
//! the Dioxus views and Swift for the SwiftUI app, committed and drift-gated with `--check`.

use std::fs;
use std::path::Path;

use anyhow::bail;
use ot_design_tokens::Tokens;

use crate::Mode;

const CSS: &str = "crates/ui/assets/tokens.css";
const SWIFT: &str = "native/apple/Shared/Tokens.swift";

pub(crate) fn run(root: &Path, mode: Mode) -> anyhow::Result<()> {
    let tokens = Tokens::load()?;
    let mut drifted = Vec::new();
    for (path, contents) in [(CSS, tokens.to_css()), (SWIFT, tokens.to_swift())] {
        let file = root.join(path);
        match mode {
            Mode::Write => {
                if let Some(dir) = file.parent() {
                    fs::create_dir_all(dir)?;
                }
                fs::write(&file, contents)?;
                println!("tokens: wrote {path}");
            }
            Mode::Check => {
                if fs::read_to_string(&file).ok().as_deref() != Some(contents.as_str()) {
                    eprintln!("error: {path} is out of date");
                    drifted.push(path);
                }
            }
        }
    }
    if !drifted.is_empty() {
        bail!("tokens: generated files drifted; run `cargo xtask tokens` and commit the result");
    }
    if mode == Mode::Check {
        println!("tokens: generated files are up to date");
    }
    Ok(())
}
