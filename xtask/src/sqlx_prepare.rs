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
use std::path::Path;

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
    // Its own target dir, so the online build never shares artifacts with offline ones.
    let own_target = target_dir(root)?.join("sqlx-prepare");
    // The macros only run when their crate recompiles. Cleaning those crates out of this
    // command's own target dir forces it without touching a source file, which would leave
    // every other build of the worktree stale too (it recompiled 11 crates after each check).
    let mut clean = workspace::cargo();
    clean
        .current_dir(root)
        .arg("clean")
        .env("CARGO_TARGET_DIR", &own_target);
    for name in crates.iter().map(String::as_str) {
        clean.args(["--package", name]);
    }
    workspace::run(&mut clean)?;
    let mut check = workspace::cargo();
    check
        .current_dir(root)
        .arg("check")
        .env("DATABASE_URL", format!("sqlite:{}", db.display()))
        .env("SQLX_OFFLINE", "false")
        .env("SQLX_OFFLINE_DIR", &out)
        .env("CARGO_TARGET_DIR", &own_target);
    for name in &crates {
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

/// Workspace crates that depend on sqlx directly. Each must have a library, the target the query
/// macros are checked through.
fn sqlx_crates(root: &Path) -> anyhow::Result<Vec<String>> {
    let metadata = workspace::metadata_no_deps(root)?;
    let mut crates = Vec::new();
    for package in metadata.workspace_packages() {
        if package.name.as_str() == "xtask"
            || !package.dependencies.iter().any(|d| d.name == "sqlx")
        {
            continue;
        }
        if !package.targets.iter().any(|t| t.is_lib()) {
            bail!("{} uses sqlx but has no library", package.name);
        }
        crates.push(package.name.to_string());
    }
    Ok(crates)
}
