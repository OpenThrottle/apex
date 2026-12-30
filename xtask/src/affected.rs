//! `cargo xtask affected`: changed files → the workspace crates to check.
//!
//! A file belongs to the crate whose directory holds it most closely. A change to a crate affects
//! it and every crate that depends on it, transitively (dev-dependencies included, because their
//! tests compile against it). A change to workspace-wide configuration affects every crate. Any
//! other file (docs, skills, fixtures outside a crate) affects none.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use clap::ValueEnum;

use crate::workspace;

/// Root files whose change can alter how every crate builds or lints.
const GLOBAL_FILES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "clippy.toml",
    "deny.toml",
    "rust-toolchain.toml",
    "rustfmt.toml",
];

/// Folders whose change can alter how every crate builds or is checked.
const GLOBAL_DIRS: &[&str] = &[".cargo/", ".github/workflows/"];

/// Folders outside any crate that a crate compiles in: the migrations (`sqlx::migrate!`) and the
/// offline query data (`sqlx::query!`) belong to `ot-store`, and so to everything that uses it. The
/// project palette in `tokens.toml` is compiled into `ot-domain` (`project_color_for`). The install
/// scripts are tested by `xtask`. `ot-ssh` asks for the archives `release-assets.sh` names, and a test
/// there compares the two. The schemas of the committed `.openthrottle` files, and apex's own such
/// files, are checked against the parsers by tests in `ot-git`; the theme schema by one in `ot-themes`. The patched Dioxus crates are outside the workspace, below `ot-ui`.
const BORROWED_DIRS: &[(&str, &str)] = &[
    ("databases/", "ot-store"),
    (".sqlx/", "ot-store"),
    ("scripts/install/", "xtask"),
    (".github/scripts/release-assets.sh", "ot-ssh"),
    ("vendor/", "ot-ui"),
    ("crates/design-tokens/tokens.toml", "ot-domain"),
    // The first match counts, so the theme schema comes before its folder.
    ("schemas/theme.schema.json", "ot-themes"),
    ("schemas/", "ot-git"),
    (".openthrottle/browser.json", "ot-git"),
    (".openthrottle/ot-loop.json", "ot-git"),
    (".openthrottle/project.json", "ot-git"),
    (".openthrottle/worktree.json", "ot-git"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Format {
    /// One crate per line.
    Lines,
    /// `-p a -p b`, ready to splice into a cargo command.
    CargoArgs,
    /// A JSON array of crate names.
    Json,
}

/// A workspace crate: its name and its directory relative to the workspace root, with no
/// trailing slash.
#[derive(Debug, Clone)]
pub(crate) struct Crate {
    pub(crate) name: String,
    pub(crate) dir: String,
}

pub(crate) fn run(root: &Path, base: &str, format: Format) -> anyhow::Result<()> {
    print(&scope(root, base)?.affected, format)
}

/// What changed since `base`, and the crates that change affects.
pub(crate) struct Scope {
    /// Changed files, relative to the workspace root: committed since the merge-base with `base`,
    /// uncommitted and untracked.
    pub(crate) files: Vec<String>,
    /// The crates those files touch, plus every dependent.
    pub(crate) affected: BTreeSet<String>,
}

/// The changed files since `base` and the crates they affect, from one listing so every consumer
/// sees the same files.
pub(crate) fn scope(root: &Path, base: &str) -> anyhow::Result<Scope> {
    let metadata = workspace::metadata(root)?;
    let crates = crates(&metadata);
    let mut dependents: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for package in metadata.workspace_packages() {
        for dep in &package.dependencies {
            if dep.path.is_some() {
                dependents
                    .entry(dep.name.clone())
                    .or_default()
                    .insert(package.name.to_string());
            }
        }
    }
    let files = changed_files(root, base)?;
    let affected = affected(&crates, &dependents, &files);
    Ok(Scope { files, affected })
}

/// Every workspace crate and its folder.
pub(crate) fn crates(metadata: &cargo_metadata::Metadata) -> Vec<Crate> {
    let root_dir = metadata.workspace_root.as_std_path();
    metadata
        .workspace_packages()
        .into_iter()
        .filter_map(|package| {
            let dir = package
                .manifest_path
                .parent()?
                .as_std_path()
                .strip_prefix(root_dir)
                .ok()?;
            Some(Crate {
                name: package.name.to_string(),
                dir: dir.to_string_lossy().into_owned(),
            })
        })
        .collect()
}

/// The crates that own an uncommitted or untracked file, without their dependents.
pub(crate) fn changed_crates(root: &Path, crates: &[Crate]) -> anyhow::Result<BTreeSet<String>> {
    Ok(changed_files(root, "HEAD")?
        .iter()
        .filter_map(|file| owner(crates, file))
        .map(|krate| krate.name.clone())
        .collect())
}

/// Files changed since the merge-base with `base`, including uncommitted and untracked ones.
fn changed_files(root: &Path, base: &str) -> anyhow::Result<Vec<String>> {
    let git = |args: &[&str]| workspace::output(Command::new("git").current_dir(root).args(args));
    let merge_base = git(&["merge-base", base, "HEAD"])?;
    let mut files: BTreeSet<String> = BTreeSet::new();
    files.extend(
        git(&["diff", "--name-only", merge_base.trim()])?
            .lines()
            .map(str::to_owned),
    );
    files.extend(
        git(&["ls-files", "--others", "--exclude-standard"])?
            .lines()
            .map(str::to_owned),
    );
    Ok(files.into_iter().collect())
}

pub(crate) fn affected(
    crates: &[Crate],
    dependents: &BTreeMap<String, BTreeSet<String>>,
    files: &[String],
) -> BTreeSet<String> {
    let is_global = |file: &str| {
        GLOBAL_FILES.contains(&file) || GLOBAL_DIRS.iter().any(|dir| file.starts_with(dir))
    };
    if files.iter().any(|file| is_global(file)) {
        return crates.iter().map(|krate| krate.name.clone()).collect();
    }
    let mut affected: BTreeSet<String> = files
        .iter()
        .filter_map(|file| owner(crates, file))
        .map(|krate| krate.name.clone())
        .collect();
    affected.extend(files.iter().filter_map(|file| {
        BORROWED_DIRS
            .iter()
            .find(|(dir, _)| file.starts_with(dir))
            .map(|(_, krate)| (*krate).to_owned())
    }));
    let mut stack: Vec<String> = affected.iter().cloned().collect();
    while let Some(next) = stack.pop() {
        for dependent in dependents.get(&next).into_iter().flatten() {
            if affected.insert(dependent.clone()) {
                stack.push(dependent.clone());
            }
        }
    }
    affected
}

/// The crate whose directory most closely contains `file`.
fn owner<'a>(crates: &'a [Crate], file: &str) -> Option<&'a Crate> {
    crates
        .iter()
        .filter(|krate| {
            file.strip_prefix(&krate.dir)
                .is_some_and(|rest| rest.starts_with('/'))
        })
        .max_by_key(|krate| krate.dir.len())
}

fn print(affected: &BTreeSet<String>, format: Format) -> anyhow::Result<()> {
    match format {
        Format::Lines => affected.iter().for_each(|name| println!("{name}")),
        Format::CargoArgs => {
            let args: Vec<String> = affected.iter().map(|name| format!("-p {name}")).collect();
            println!("{}", args.join(" "));
        }
        Format::Json => println!("{}", serde_json::to_string(affected)?),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crates() -> Vec<Crate> {
        [
            ("ot-domain", "crates/domain"),
            ("ot-api", "crates/api"),
            ("ot-client", "crates/client"),
            ("ot", "applications/cli"),
            ("xtask", "xtask"),
        ]
        .into_iter()
        .map(|(name, dir)| Crate {
            name: name.into(),
            dir: dir.into(),
        })
        .collect()
    }

    fn dependents() -> BTreeMap<String, BTreeSet<String>> {
        [
            ("ot-domain", "ot-api"),
            ("ot-api", "ot-client"),
            ("ot-client", "ot"),
        ]
        .into_iter()
        .map(|(dep, dependent)| (dep.to_owned(), BTreeSet::from([dependent.to_owned()])))
        .collect()
    }

    fn run(files: &[&str]) -> Vec<String> {
        let files: Vec<String> = files.iter().map(|file| (*file).to_owned()).collect();
        affected(&crates(), &dependents(), &files)
            .into_iter()
            .collect()
    }

    #[test]
    fn a_migration_belongs_to_the_store() {
        let crates = [Crate {
            name: "ot-store".into(),
            dir: "crates/store".into(),
        }];
        let files = ["databases/openthrottle/migrations/0003_x.sql".to_owned()];
        let affected = affected(&crates, &BTreeMap::new(), &files);
        assert_eq!(affected.into_iter().collect::<Vec<_>>(), ["ot-store"]);
    }

    #[test]
    fn a_config_schema_belongs_to_the_parsers() {
        let crates = [Crate {
            name: "ot-git".into(),
            dir: "crates/git".into(),
        }];
        for file in ["schemas/project.schema.json", ".openthrottle/worktree.json"] {
            let affected = affected(&crates, &BTreeMap::new(), &[file.to_owned()]);
            assert_eq!(affected.into_iter().collect::<Vec<_>>(), ["ot-git"]);
        }
    }

    #[test]
    fn the_theme_schema_belongs_to_the_theme_parser() {
        let files = ["schemas/theme.schema.json".to_owned()];
        let affected = affected(&crates(), &BTreeMap::new(), &files);
        assert_eq!(affected.into_iter().collect::<Vec<_>>(), ["ot-themes"]);
    }

    #[test]
    fn a_leaf_change_affects_only_that_crate() {
        assert_eq!(run(&["applications/cli/src/main.rs"]), ["ot"]);
    }

    #[test]
    fn a_change_ripples_to_every_dependent() {
        assert_eq!(
            run(&["crates/domain/src/lib.rs"]),
            ["ot", "ot-api", "ot-client", "ot-domain"]
        );
    }

    #[test]
    fn workspace_config_affects_everything() {
        assert_eq!(run(&["Cargo.lock"]).len(), crates().len());
        assert_eq!(run(&[".github/workflows/ci.yml"]).len(), crates().len());
    }

    #[test]
    fn docs_affect_nothing() {
        assert!(run(&["docs/decisions/0001-local-only.md", "README.md"]).is_empty());
    }

    #[test]
    fn a_sibling_with_a_shared_prefix_is_not_the_owner() {
        let crates = vec![
            Crate {
                name: "ot-app".into(),
                dir: "applications/app".into(),
            },
            Crate {
                name: "ot-app-core".into(),
                dir: "crates/app-core".into(),
            },
            Crate {
                name: "ot-api".into(),
                dir: "crates/api".into(),
            },
        ];
        let files = vec!["crates/app-core/src/lib.rs".to_owned()];
        let found: Vec<String> = affected(&crates, &BTreeMap::new(), &files)
            .into_iter()
            .collect();
        assert_eq!(found, ["ot-app-core"]);
        assert!(owner(&crates, "crates/apis/x.rs").is_none());
    }
}
