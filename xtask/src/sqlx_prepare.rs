//! `cargo xtask sqlx-prepare`: the offline query data for `sqlx::query!`, committed under `.sqlx/`
//! and drift-gated with `--check`.
//!
//! The query macros check every statement against a real schema at compile time. Builds read that
//! schema from `.sqlx/` (no `DATABASE_URL` needed), so CI and a fresh clone compile without a
//! database. This command rebuilds `.sqlx/` from the migrations: it applies them to a scratch
//! SQLite file, then recompiles each crate that uses the macros with `DATABASE_URL` pointing at it
//! and `SQLX_OFFLINE_DIR` collecting what the macros describe. It replaces `cargo sqlx prepare`,
//! so there is no `sqlx-cli` to install.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, bail};
use sqlx::Connection;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

use crate::codegen::{drift, read_dir_files, target_dir};
use crate::{Mode, workspace};

const OFFLINE_DIR: &str = ".sqlx";
const MIGRATIONS: &str = "databases/openthrottle/migrations";

pub(crate) fn run(root: &Path, mode: Mode) -> anyhow::Result<()> {
    let scratch = tempfile::tempdir()?;
    let db = scratch.path().join("schema.db");
    migrate(root, &db)?;

    let committed = root.join(OFFLINE_DIR);
    let out = match mode {
        Mode::Write => {
            if committed.exists() {
                fs::remove_dir_all(&committed)?;
            }
            committed.clone()
        }
        Mode::Check => scratch.path().join("sqlx"),
    };
    fs::create_dir_all(&out)?;

    let crates = sqlx_crates(root)?;
    // The macros only run when their crate recompiles; touching each one forces it.
    for (_, lib) in &crates {
        fs::File::options()
            .write(true)
            .open(lib)?
            .set_modified(SystemTime::now())?;
    }
    let mut check = workspace::cargo();
    check
        .current_dir(root)
        .arg("check")
        .env("DATABASE_URL", format!("sqlite:{}", db.display()))
        .env("SQLX_OFFLINE", "false")
        .env("SQLX_OFFLINE_DIR", &out)
        // Its own target dir, so the online build never shares artifacts with offline ones.
        .env("CARGO_TARGET_DIR", target_dir(root)?.join("sqlx-prepare"));
    for (name, _) in &crates {
        check.args(["--package", name]);
    }
    workspace::run(&mut check)?;

    let fresh = read_dir_files(&out)?;
    match mode {
        Mode::Write => println!(
            "sqlx-prepare: wrote {} query file(s) to {OFFLINE_DIR}",
            fresh.len()
        ),
        Mode::Check => {
            let drifted = drift(&read_dir_files(&committed).unwrap_or_default(), &fresh);
            if !drifted.is_empty() {
                for name in &drifted {
                    eprintln!("error: {OFFLINE_DIR}/{name} is out of date");
                }
                bail!(
                    "sqlx-prepare: query data drifted; run `cargo xtask sqlx-prepare` and commit the result"
                );
            }
            println!("sqlx-prepare: {OFFLINE_DIR} is up to date");
        }
    }
    Ok(())
}

/// Apply every migration to a new SQLite file.
fn migrate(root: &Path, db: &Path) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut conn = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(db)
                .create_if_missing(true),
        )
        .await?;
        Migrator::new(root.join(MIGRATIONS))
            .await?
            .run(&mut conn)
            .await
            .context("applying migrations")?;
        Ok(())
    })
}

/// Workspace crates that depend on sqlx directly, with their library's root file.
fn sqlx_crates(root: &Path) -> anyhow::Result<Vec<(String, PathBuf)>> {
    let metadata = workspace::metadata_no_deps(root)?;
    let mut crates = Vec::new();
    for package in metadata.workspace_packages() {
        if package.name.as_str() == "xtask"
            || !package.dependencies.iter().any(|d| d.name == "sqlx")
        {
            continue;
        }
        let lib = package
            .targets
            .iter()
            .find(|t| t.is_lib())
            .with_context(|| format!("{} uses sqlx but has no library", package.name))?;
        crates.push((
            package.name.to_string(),
            lib.src_path.clone().into_std_path_buf(),
        ));
    }
    Ok(crates)
}
