//! `cargo xtask licenses`: the licence of everything apex ships, in one committed file that
//! `app-core` embeds (plan 01a2d21b).
//!
//! The crates are the normal and build dependencies of the shipped binaries on the targets they
//! ship for ([`SHIPPED`]), read from `cargo metadata --locked`, with the licence and notice files
//! of their source folders. A crate with no licence file gets the standard text of its SPDX licence
//! (`xtask/licenses/`). What is not a crate is listed by hand in `licenses.toml`.
//!
//! The file is gzipped JSON: `{"texts": [..], "entries": [..]}`, each text stored once and named
//! by its index. It is sorted and holds no local path, so every machine writes the same content.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;

use anyhow::{Context, bail};
use cargo_metadata::{CargoOpt, DependencyKind, Metadata, MetadataCommand, Package, PackageId};
use flate2::{Compression, GzBuilder, read::GzDecoder};
use serde::{Deserialize, Serialize};

use crate::Mode;

const OUTPUT: &str = "crates/app-core/assets/licenses.json.gz";
const BY_HAND: &str = "licenses.toml";
const STANDARD: &str = "xtask/licenses";
/// A shorter licence file only points at the licence (siphasher 0.3's `COPYING`).
const SHORTEST_LICENSE: usize = 500;
const REGENERATE: &str = "run `cargo xtask licenses` and commit the result";

/// One target apex is released for, and what of the workspace ships on it.
struct Shipped {
    target: &'static str,
    packages: &'static [&'static str],
    /// `ot-app` built with its `mobile` feature in place of the default.
    mobile: bool,
}

const DESKTOP: &[&str] = &["ot-app", "otd", "ot", "ot-mcp"];

/// The releases of `.github/workflows/release.yml`. A Linux or Windows release adds a line.
const SHIPPED: &[Shipped] = &[
    Shipped {
        target: "aarch64-apple-darwin",
        packages: DESKTOP,
        mobile: false,
    },
    Shipped {
        target: "x86_64-apple-darwin",
        packages: DESKTOP,
        mobile: false,
    },
    Shipped {
        target: "aarch64-apple-ios",
        packages: &["ot-app"],
        mobile: true,
    },
];

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
struct Licenses {
    texts: Vec<String>,
    entries: Vec<Entry>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Entry {
    name: String,
    version: String,
    license: String,
    repository: String,
    authors: Vec<String>,
    note: String,
    files: Vec<LicenseFile>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct LicenseFile {
    name: String,
    /// An index into [`Licenses::texts`].
    text: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ByHand {
    #[serde(default)]
    patched: Vec<Patched>,
    #[serde(default)]
    component: Vec<Component>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Patched {
    #[serde(rename = "crate")]
    name: String,
    note: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Component {
    name: String,
    #[serde(default)]
    version: String,
    license: String,
    repository: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    files: Vec<String>,
    from_crate: Option<String>,
    standard: Option<String>,
}

/// An entry before its texts are numbered: (file name, text).
struct Collected {
    entry: Entry,
    texts: Vec<(String, String)>,
}

pub(crate) fn run(root: &Path, mode: Mode) -> anyhow::Result<()> {
    let (licenses, fallbacks) = generate(root)
        .with_context(|| format!("licenses: could not collect them (then {REGENERATE})"))?;
    let path = root.join(OUTPUT);
    if mode == Mode::Check {
        // The content, not the bytes: another compressor version is not a change.
        let committed = fs::read(&path).ok().and_then(|bytes| decode(&bytes).ok());
        if committed.as_ref() != Some(&licenses) {
            bail!("licenses: {OUTPUT} is out of date; {REGENERATE}");
        }
        println!("licenses: {OUTPUT} is up to date");
        return Ok(());
    }
    let bytes = encode(&licenses)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(&path, &bytes).with_context(|| format!("could not write {OUTPUT}"))?;
    println!(
        "licenses: {} entries with the standard text, having no licence file:",
        fallbacks.len()
    );
    for name in &fallbacks {
        println!("  {name}");
    }
    println!(
        "licenses: wrote {OUTPUT}: {} entries, {} texts, {} KiB",
        licenses.entries.len(),
        licenses.texts.len(),
        bytes.len().div_ceil(1024)
    );
    Ok(())
}

fn encode(licenses: &Licenses) -> anyhow::Result<Vec<u8>> {
    // `GzBuilder` writes no time or file name unless given one.
    let mut encoder = GzBuilder::new().write(Vec::new(), Compression::best());
    encoder.write_all(&serde_json::to_vec(licenses)?)?;
    Ok(encoder.finish()?)
}

fn decode(bytes: &[u8]) -> anyhow::Result<Licenses> {
    let mut json = Vec::new();
    GzDecoder::new(bytes).read_to_end(&mut json)?;
    Ok(serde_json::from_slice(&json)?)
}

/// The file's content, and the crates that got a standard text.
fn generate(root: &Path) -> anyhow::Result<(Licenses, Vec<String>)> {
    let by_hand: ByHand = toml::from_str(
        &fs::read_to_string(root.join(BY_HAND))
            .with_context(|| format!("could not read {BY_HAND}"))?,
    )
    .with_context(|| format!("could not parse {BY_HAND}"))?;

    let packages = shipped_packages(root)?;
    let mut collected = Vec::new();
    let mut fallbacks = Vec::new();
    for package in packages.values() {
        let folder = package
            .manifest_path
            .parent()
            .context("a manifest with no folder")?
            .as_std_path();
        let mut texts = crate_files(folder, package.license_file.as_ref().map(|f| f.as_str()))
            .with_context(|| format!("could not read the licence files of {}", package.name))?;
        let expression = package.license.clone().unwrap_or_default();
        if !texts
            .iter()
            .any(|(name, text)| is_license_name(name) && text.len() >= SHORTEST_LICENSE)
        {
            for id in standard_ids(root, &expression)
                .with_context(|| format!("{} {}", package.name, package.version))?
            {
                texts.push((format!("{id} (standard text)"), standard_text(root, &id)?));
            }
            fallbacks.push(format!(
                "{} {} ({expression})",
                package.name, package.version
            ));
        }
        collected.push(Collected {
            entry: Entry {
                name: package.name.to_string(),
                version: package.version.to_string(),
                license: expression,
                repository: package.repository.clone().unwrap_or_default(),
                authors: package.authors.clone(),
                // A path package is the copy in `vendor/`; another version of it may not be.
                note: by_hand
                    .patched
                    .iter()
                    .find(|p| package.source.is_none() && p.name == package.name.as_str())
                    .map(|p| p.note.clone())
                    .unwrap_or_default(),
                files: Vec::new(),
            },
            texts,
        });
    }
    check_vendored(root, &by_hand.patched, &collected)?;

    for component in by_hand.component {
        let texts = component_texts(root, &component, &packages)
            .with_context(|| format!("{BY_HAND}: {}", component.name))?;
        collected.push(Collected {
            entry: Entry {
                name: component.name,
                version: component.version,
                license: component.license,
                repository: component.repository,
                authors: Vec::new(),
                note: component.note,
                files: Vec::new(),
            },
            texts,
        });
    }
    fallbacks.sort();
    let licenses = number(collected)?;
    refuse_local_paths(root, &licenses)?;
    Ok((licenses, fallbacks))
}

/// Every third-party package in a shipped binary, on any target it ships for.
fn shipped_packages(root: &Path) -> anyhow::Result<BTreeMap<(String, String, String), Package>> {
    let mut packages = BTreeMap::new();
    for shipped in SHIPPED {
        let mut command = MetadataCommand::new();
        command
            .manifest_path(root.join("Cargo.toml"))
            .other_options(vec![
                "--locked".to_owned(),
                "--filter-platform".to_owned(),
                shipped.target.to_owned(),
            ]);
        if shipped.mobile {
            command
                .features(CargoOpt::NoDefaultFeatures)
                .features(CargoOpt::SomeFeatures(vec!["ot-app/mobile".to_owned()]));
        }
        let metadata = command
            .exec()
            .with_context(|| format!("cargo metadata failed for {}", shipped.target))?;
        let linked = linked(&metadata, shipped.packages)?;
        for package in &metadata.packages {
            if linked.contains(&package.id) && !metadata.workspace_members.contains(&package.id) {
                packages.insert(
                    (
                        package.name.to_string(),
                        package.version.to_string(),
                        // Two sources of one version are two packages; the id alone would sort
                        // by local path for a vendored one.
                        package
                            .source
                            .as_ref()
                            .map(ToString::to_string)
                            .unwrap_or_default(),
                    ),
                    package.clone(),
                );
            }
        }
    }
    Ok(packages)
}

/// The packages reached from `roots` through normal and build dependencies.
fn linked<'a>(metadata: &'a Metadata, roots: &[&str]) -> anyhow::Result<BTreeSet<&'a PackageId>> {
    let resolve = metadata.resolve.as_ref().context("no resolved graph")?;
    let nodes: BTreeMap<_, _> = resolve.nodes.iter().map(|node| (&node.id, node)).collect();
    let mut todo = Vec::new();
    for name in roots {
        let root = metadata
            .workspace_packages()
            .into_iter()
            .find(|package| package.name.as_str() == *name)
            .with_context(|| format!("no workspace package `{name}`"))?;
        todo.push(&root.id);
    }
    let mut seen: BTreeSet<&PackageId> = todo.iter().copied().collect();
    while let Some(id) = todo.pop() {
        let node = nodes.get(id).context("a package with no node")?;
        for dependency in &node.deps {
            let ships = dependency
                .dep_kinds
                .iter()
                .any(|kind| kind.kind != DependencyKind::Development);
            if ships && seen.insert(&dependency.pkg) {
                todo.push(&dependency.pkg);
            }
        }
    }
    Ok(seen)
}

/// Whether a file of this name holds a licence, rather than only a notice.
fn is_license_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    ["licen", "copying", "unlicense"]
        .iter()
        .any(|part| lower.contains(part))
        // `LICENSES/MIT.txt` is one; a nested `src/x/LICENSE` covers only what is beside it.
        && (!lower.contains('/') || lower.starts_with("licenses/"))
}

fn is_license_or_notice(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let (folder, name) = lower.rsplit_once('/').unwrap_or(("", &lower));
    let source = [".rs", ".spdx", ".toml", ".json", ".py", ".sh", ".yml"]
        .iter()
        .any(|extension| name.ends_with(extension));
    let named = ["licen", "copying", "unlicense"]
        .iter()
        .any(|part| name.contains(part))
        || name.starts_with("notice")
        || name.starts_with("copyright");
    // A hidden file is tooling's, such as wry's `.license_template`.
    !source && !name.starts_with('.') && (named || folder == "licenses")
}

/// The licence and notice files of a crate's source folder, by their path in it.
fn crate_files(folder: &Path, license_file: Option<&str>) -> anyhow::Result<Vec<(String, String)>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![(folder.to_owned(), String::new())];
    while let Some((folder, prefix)) = folders.pop() {
        for item in fs::read_dir(&folder)? {
            let item = item?;
            let name = item.file_name().to_string_lossy().into_owned();
            let path = format!("{prefix}{name}");
            if item.file_type()?.is_dir() {
                // Not shipped: a dependency's tests, examples and build output.
                if !matches!(
                    name.as_str(),
                    "tests" | "benches" | "examples" | "fuzz" | "target" | ".git" | ".github"
                ) {
                    folders.push((item.path(), format!("{path}/")));
                }
            } else if is_license_or_notice(&path) {
                found.insert(path, read_text(&item.path())?);
            }
        }
    }
    let mut files: Vec<(String, String)> = found
        .into_iter()
        .filter(|(_, text)| !text.is_empty())
        .collect();
    // The manifest's own `license-file`, whatever its name.
    if let Some(named) = license_file {
        let text = read_text(&folder.join(named))?;
        if !files.iter().any(|(_, other)| *other == text) {
            files.push(("LICENSE".to_owned(), text));
        }
    }
    Ok(files)
}

/// A file as text with `\n` line ends and no trailing blank lines.
fn read_text(path: &Path) -> anyhow::Result<String> {
    let bytes = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
    Ok(text.trim_end().to_owned())
}

/// The standard texts that stand for `expression`: every licence of an `AND`, else one of the
/// alternatives, Apache-2.0 first since its text needs no copyright line.
fn standard_ids(root: &Path, expression: &str) -> anyhow::Result<Vec<String>> {
    let ids: Vec<&str> = expression
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '/'))
        .filter(|id| !matches!(*id, "" | "AND" | "OR" | "WITH"))
        .collect();
    let have = |id: &&str| root.join(STANDARD).join(format!("{id}.txt")).is_file();
    let chosen: Vec<&str> = if expression.contains(" AND ") {
        if ids.iter().all(have) {
            ids
        } else {
            Vec::new()
        }
    } else {
        ["Apache-2.0", "MIT"]
            .iter()
            .find(|id| ids.contains(id))
            .copied()
            .or_else(|| ids.iter().copied().find(have))
            .into_iter()
            .collect()
    };
    if chosen.is_empty() {
        bail!(
            "no licence file, and no standard text for `{expression}`: add it to {STANDARD}/<id>.txt"
        );
    }
    Ok(chosen.into_iter().map(str::to_owned).collect())
}

fn standard_text(root: &Path, id: &str) -> anyhow::Result<String> {
    read_text(&root.join(STANDARD).join(format!("{id}.txt")))
}

fn component_texts(
    root: &Path,
    component: &Component,
    packages: &BTreeMap<(String, String, String), Package>,
) -> anyhow::Result<Vec<(String, String)>> {
    if let Some(id) = &component.standard {
        return Ok(vec![(
            format!("{id} (standard text)"),
            standard_text(root, id)?,
        )]);
    }
    let folder = match &component.from_crate {
        Some(name) => packages
            .values()
            .find(|package| package.name.as_str() == name)
            .with_context(|| format!("`{name}` is not a shipped crate any more"))?
            .manifest_path
            .parent()
            .context("a manifest with no folder")?
            .as_std_path()
            .to_owned(),
        None => root.to_owned(),
    };
    if component.files.is_empty() {
        bail!("needs `files` or `standard`");
    }
    component
        .files
        .iter()
        .map(|file| {
            let name = file.rsplit('/').next().unwrap_or(file);
            Ok((name.to_owned(), read_text(&folder.join(file))?))
        })
        .collect()
}

/// Every folder of `vendor/` is a shipped crate with a `[[patched]]` note.
fn check_vendored(root: &Path, patched: &[Patched], crates: &[Collected]) -> anyhow::Result<()> {
    for item in fs::read_dir(root.join("vendor"))? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        if item.file_type()?.is_dir() && !patched.iter().any(|p| p.name == name) {
            bail!("vendor/{name} has no [[patched]] entry in {BY_HAND}");
        }
    }
    for p in patched {
        if !crates.iter().any(|c| c.entry.name == p.name) {
            bail!("{BY_HAND}: `{}` is not a shipped crate", p.name);
        }
    }
    Ok(())
}

/// Sort the entries and store each distinct text once.
fn number(mut collected: Vec<Collected>) -> anyhow::Result<Licenses> {
    collected.sort_by_cached_key(|c| (c.entry.name.to_ascii_lowercase(), c.entry.version.clone()));
    let mut licenses = Licenses::default();
    let mut seen = BTreeMap::new();
    for Collected { mut entry, texts } in collected {
        if texts.is_empty() || texts.iter().any(|(_, text)| text.is_empty()) {
            bail!("{} {} has no licence text", entry.name, entry.version);
        }
        for (name, text) in texts {
            let index = *seen.entry(text.clone()).or_insert_with(|| {
                licenses.texts.push(text);
                licenses.texts.len() - 1
            });
            entry.files.push(LicenseFile { name, text: index });
        }
        licenses.entries.push(entry);
    }
    Ok(licenses)
}

/// The output must not name this machine's folders.
fn refuse_local_paths(root: &Path, licenses: &Licenses) -> anyhow::Result<()> {
    let json = serde_json::to_string(licenses)?;
    let local = [
        Some(root.as_os_str().to_owned()),
        std::env::var_os("HOME"),
        std::env::var_os("CARGO_HOME"),
    ];
    for path in local.into_iter().flatten() {
        let path = path.to_string_lossy();
        if path.len() > 1 && json.contains(path.as_ref()) {
            bail!("the output holds the local path {path}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> std::path::PathBuf {
        crate::workspace::root().unwrap()
    }

    #[test]
    fn the_committed_file_has_what_is_listed_by_hand() {
        let licenses = decode(&fs::read(root().join(OUTPUT)).unwrap()).unwrap();
        for name in [
            "xterm.js",
            "xterm.js fit addon",
            "xterm.js WebGL addon",
            "dioxus-desktop",
            "tao",
            "Foxit fonts (PDF previews)",
        ] {
            assert!(licenses.entries.iter().any(|e| e.name == name), "{name}");
        }
        for entry in &licenses.entries {
            assert!(!entry.files.is_empty(), "{}", entry.name);
            for file in &entry.files {
                assert!(!licenses.texts[file.text].is_empty(), "{}", entry.name);
            }
        }
    }

    #[test]
    fn the_model_entry_names_the_pinned_revision() {
        let by_hand = fs::read_to_string(root().join(BY_HAND)).unwrap();
        let source = fs::read_to_string(root().join("crates/search/src/lazy.rs")).unwrap();
        let revision = source
            .split_once("MODEL_REVISION: &str = \"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .unwrap()
            .0;
        assert!(by_hand.contains(revision), "{revision}");
    }

    #[test]
    fn encoding_is_the_same_twice_and_reads_back() {
        let licenses = number(vec![collected("b", "same"), collected("A", "same")]).unwrap();
        assert_eq!(licenses.texts, ["same"]);
        assert_eq!(licenses.entries[0].name, "A");
        let bytes = encode(&licenses).unwrap();
        assert_eq!(bytes, encode(&licenses).unwrap());
        assert_eq!(decode(&bytes).unwrap(), licenses);
    }

    #[test]
    fn an_entry_without_a_text_is_refused() {
        assert!(number(vec![collected("a", "")]).is_err());
    }

    #[test]
    fn licence_and_notice_files_are_told_from_source() {
        for path in [
            "LICENSE-MIT",
            "COPYING",
            "NOTICE",
            "assets/LICENSE_FOXIT",
            "LICENSES/Apache-2.0.txt",
        ] {
            assert!(is_license_or_notice(path), "{path}");
        }
        for path in [
            "src/license.rs",
            "LICENSE.spdx",
            ".license_template",
            "README.md",
        ] {
            assert!(!is_license_or_notice(path), "{path}");
        }
        assert!(is_license_name("LICENSES/MIT.txt"));
        assert!(!is_license_name("NOTICE"));
        assert!(!is_license_name("src/spin/LICENSE"));
    }

    #[test]
    fn a_standard_text_is_chosen_from_the_expression() {
        let ids = |expression| standard_ids(&root(), expression);
        assert_eq!(ids("MIT OR Apache-2.0").unwrap(), ["Apache-2.0"]);
        assert_eq!(ids("MIT/Apache-2.0").unwrap(), ["Apache-2.0"]);
        assert_eq!(ids("BSD-3-Clause").unwrap(), ["BSD-3-Clause"]);
        assert_eq!(
            ids("BSD-3-Clause AND MIT").unwrap(),
            ["BSD-3-Clause", "MIT"]
        );
        assert!(ids("Nonsense-1.0").is_err());
        assert!(ids("MIT AND Nonsense-1.0").is_err());
    }

    fn collected(name: &str, text: &str) -> Collected {
        Collected {
            entry: Entry {
                name: name.to_owned(),
                version: String::new(),
                license: String::new(),
                repository: String::new(),
                authors: Vec::new(),
                note: String::new(),
                files: Vec::new(),
            },
            texts: vec![("LICENSE".to_owned(), text.to_owned())],
        }
    }
}
