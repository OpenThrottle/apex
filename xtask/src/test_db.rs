//! `cargo xtask test-db`: nextest's `test-db` setup script (`.config/nextest.toml`). Makes one
//! database with every migration applied and names it for the tests in nextest's `NEXTEST_ENV`
//! file. A debug build of `ot-store` copies it whenever it creates a new database, in the test's
//! own process or in an `otd` the test starts, instead of replaying every migration: that replay
//! was three quarters of the CPU `otd` used to start (0.65 s against 0.18 s, 154 migrations).
//!
//! The file is named from the migrations' versions and checksums, so a changed migration makes a
//! new one. `ot-store` still runs its migrator over each copy, which refuses a checksum that does
//! not match and applies what is missing.

use std::path::Path;
use std::time::{Duration, SystemTime};

use anyhow::Context;
use sha2::{Digest, Sha256};
use sqlx::migrate::Migrator;

use crate::codegen::target_dir;
use crate::sqlx_prepare::{MIGRATIONS, migrate};

/// The variable `crates/store/src/db.rs` reads.
const ENV: &str = "OT_TEST_DB_TEMPLATE";

/// How long another checkout state's template stays, for a run that may still use it.
const KEEP: Duration = Duration::from_secs(24 * 3600);

pub(crate) fn run(root: &Path) -> anyhow::Result<()> {
    let dir = target_dir(root)?.join("test-db");
    std::fs::create_dir_all(&dir)?;
    let template = dir.join(format!("{}.db", key(root)?));
    if template.is_file() {
        println!("test-db: reusing {}", template.display());
    } else {
        // Whole before it has its name: two runs at once each make one, and either will do.
        let scratch = tempfile::tempdir_in(&dir)?;
        let partial = scratch.path().join("template.db");
        migrate(root, &partial)?;
        std::fs::rename(&partial, &template)
            .with_context(|| format!("naming {}", template.display()))?;
        println!("test-db: made {}", template.display());
    }
    remove_old(&dir, &template);
    if let Some(file) = std::env::var_os("NEXTEST_ENV") {
        use std::io::Write as _;
        let mut env = std::fs::OpenOptions::new().append(true).open(file)?;
        writeln!(env, "{ENV}={}", template.display())?;
    }
    Ok(())
}

/// A name for the migrations as they are now.
fn key(root: &Path) -> anyhow::Result<String> {
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let migrator = runtime.block_on(Migrator::new(root.join(MIGRATIONS)))?;
    let mut hash = Sha256::new();
    for migration in migrator.iter() {
        hash.update(migration.version.to_le_bytes());
        hash.update(&migration.checksum);
    }
    Ok(hash.finalize()[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Delete templates of other migrations once they are old. Best effort: a leftover is 2 MB.
fn remove_old(dir: &Path, current: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| {
                SystemTime::now()
                    .duration_since(at)
                    .is_ok_and(|age| age > KEEP)
            });
        if old && path != current && path.extension().is_some_and(|ext| ext == "db") {
            let _ = std::fs::remove_file(path);
        }
    }
}
