//! `cargo xtask sweep`: delete build units cargo could never reuse.
//!
//! Cargo never garbage-collects `target/`: units from old commits, other feature sets and other
//! `-p` selections stay for the life of a worktree. A unit is `<profile>/build/<pkg>/<hash>/`, and
//! it is dead by cargo's own freshness test when:
//!
//! - a source its `out/*.d` depfile lists is newer than its `fingerprint/invoked.timestamp`, or
//!   no longer exists;
//! - it is a registry package whose `name@version` is not in the worktree's `Cargo.lock`; or
//! - a dependency it records in `fingerprint/<kind>-<name>.json` is dead, or matches no unit.
//!
//! A `build-script-run` unit (no depfile) is dead only when the build-script unit it runs is.
//! Dead units are deleted, live ones kept however old, and nothing written in the last
//! `--min-age` minutes is touched. A unit whose files cannot be read is kept and reported.
//!
//! An `incremental/<crate>-<id>/` dir goes with its unit. rustc hard-links the files a unit keeps
//! in `out/` (its `.rmeta`, its `.rcgu.o` objects) from the incremental session it built them
//! in, so a shared inode ties the two exactly. A dir with no such link (check-mode executables,
//! platforms that keep no objects) falls back to a count: per crate, keep as many of the newest
//! unlinked dirs as the crate has kept units with no link, and delete the rest.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use anyhow::{Context, bail};
use cargo_metadata::MetadataCommand;
use serde::Deserialize;

use crate::workspace;

/// Target dirs of their own that the repo's automation keeps inside the workspace's.
const NESTED: [&str; 3] = ["test-bins", "sqlx-prepare", "swift-smoke"];

/// Cargo's locks in a profile dir; which ones exist depends on the cargo version.
const CARGO_LOCKS: [&str; 3] = [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"];

/// The lock `tests/support/bins.rs` holds in `test-bins` while it builds and copies binaries.
const TEST_BINS_LOCK: &str = ".ot-test-bins.lock";

/// What a unit's own fingerprint file is called when it runs a build script.
const RUN_PREFIX: &str = "run-";

/// The name a unit gives the dependency on its package's build-script run.
const BUILD_SCRIPT_DEP: &str = "build_script_build";

/// The default `--min-age`: nothing written in the last this many minutes is deleted.
pub(crate) const DEFAULT_MIN_AGE_MINUTES: u64 = 30;

pub(crate) struct Options {
    pub(crate) min_age_minutes: u64,
    pub(crate) dry_run: bool,
    pub(crate) all_worktrees: bool,
}

pub(crate) fn run(root: &Path, options: &Options) -> anyhow::Result<()> {
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(
            options.min_age_minutes.saturating_mul(60),
        ))
        .context("--min-age reaches back too far")?;
    let worktrees = if options.all_worktrees {
        worktrees(root)?
    } else {
        vec![root.to_path_buf()]
    };

    // A map, because a shared CARGO_TARGET_DIR gives every worktree the same one; the first
    // worktree that builds there resolves its relative source paths and its lockfile.
    let mut targets = BTreeMap::new();
    for worktree in &worktrees {
        let target = target_dir(worktree);
        for dir in NESTED
            .iter()
            .map(|name| target.join(name))
            .chain([target.clone()])
        {
            if dir.is_dir() {
                let dir = ot_platform::files::canonicalize(&dir)
                    .with_context(|| format!("resolving {}", dir.display()))?;
                targets.entry(dir).or_insert_with(|| worktree.clone());
            }
        }
    }

    let verb = if options.dry_run {
        "would free"
    } else {
        "freed"
    };
    let mut lockfiles = HashMap::new();
    let (mut total, mut skipped) = (0, 0);
    for (target, worktree) in &targets {
        let lock = lockfiles
            .entry(worktree.clone())
            .or_insert_with(|| lockfile(worktree));
        let context = Basis {
            worktree,
            lock: lock.as_ref(),
            cutoff,
        };
        match sweep_target(target, &context, options.dry_run)? {
            Outcome::Locked(lock) => {
                skipped += 1;
                println!("{}: skipped, {} is held", target.display(), lock.display());
            }
            Outcome::Swept(report) => {
                let bytes = report.freed;
                total += bytes;
                if options.dry_run {
                    for unit in report.dead.iter().chain(&report.incremental) {
                        println!("  {} ({})", unit.path.display(), human(unit.bytes));
                    }
                }
                println!(
                    "{}: {verb} {} in {} dead unit(s) and {} incremental dir(s)",
                    target.display(),
                    human(bytes),
                    report.dead.len(),
                    report.incremental.len()
                );
                if !report.young.is_empty() {
                    println!(
                        "  kept {} dead unit(s) or incremental dir(s) ({}) written in the last {} \
                         minute(s)",
                        report.young.len(),
                        human(size(&report.young)),
                        options.min_age_minutes
                    );
                }
                if !report.unreadable.is_empty() {
                    println!(
                        "  skipped (unreadable): {} unit(s), {}",
                        report.unreadable.len(),
                        human(report.unreadable.iter().map(|(unit, _)| unit.bytes).sum())
                    );
                    if options.dry_run {
                        for (unit, reason) in &report.unreadable {
                            println!("    {}: {reason}", unit.path.display());
                        }
                    }
                }
            }
        }
    }
    println!(
        "sweep: {verb} {} in total; {skipped} target dir(s) skipped",
        human(total)
    );
    Ok(())
}

/// The checkouts `git worktree list` knows that still exist on disk.
fn worktrees(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let list = workspace::output(Command::new("git").current_dir(root).args([
        "worktree",
        "list",
        "--porcelain",
    ]))?;
    Ok(parse_worktrees(&list)
        .into_iter()
        .filter(|path| path.is_dir())
        .collect())
}

fn parse_worktrees(porcelain: &str) -> Vec<PathBuf> {
    porcelain
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .collect()
}

/// Where cargo builds for `worktree` (`CARGO_TARGET_DIR` and config included). A checkout cargo
/// cannot read, such as a branch with a broken manifest, gets `.cargo/config.toml`'s
/// `target.noindex/`.
fn target_dir(worktree: &Path) -> PathBuf {
    MetadataCommand::new()
        .current_dir(worktree)
        .no_deps()
        .exec()
        .map(|metadata| metadata.target_directory.into_std_path_buf())
        .unwrap_or_else(|_| worktree.join("target.noindex"))
}

/// Every `(name, version)` in a worktree's `Cargo.lock`. Without one, versions are not checked.
type Lock = HashSet<(String, String)>;

fn lockfile(worktree: &Path) -> Option<Lock> {
    let path = worktree.join("Cargo.lock");
    let text = fs::read_to_string(&path).ok()?;
    match parse_lock(&text) {
        Ok(lock) => Some(lock),
        Err(error) => {
            eprintln!(
                "sweep: not checking versions, {}: {error:#}",
                path.display()
            );
            None
        }
    }
}

fn parse_lock(text: &str) -> anyhow::Result<Lock> {
    #[derive(Deserialize)]
    struct LockFile {
        #[serde(default)]
        package: Vec<Package>,
    }
    #[derive(Deserialize)]
    struct Package {
        name: String,
        version: String,
    }
    let lock: LockFile = toml::from_str(text)?;
    Ok(lock
        .package
        .into_iter()
        .map(|package| (package.name, package.version))
        .collect())
}

/// What a target dir's units are judged against.
struct Basis<'a> {
    /// Where the relative source paths in depfiles start.
    worktree: &'a Path,
    lock: Option<&'a Lock>,
    /// Units with a file newer than this are kept, dead or not.
    cutoff: SystemTime,
}

enum Outcome {
    /// Another process holds this lock, so nothing in the target dir was touched.
    Locked(PathBuf),
    Swept(Report),
}

#[derive(Default)]
struct Report {
    /// Deleted, unless this was a dry run.
    dead: Vec<Unit>,
    /// `incremental/` dirs whose units went, or that the crate has no unit left for. Deleted,
    /// unless this was a dry run.
    incremental: Vec<Unit>,
    /// Dead units and incremental dirs, kept because something in them is younger than
    /// `--min-age`.
    young: Vec<Unit>,
    /// Kept because their files could not be read, with why.
    unreadable: Vec<(Unit, String)>,
    /// What deleting `dead` and `incremental` frees on disk. Less than their sizes added up:
    /// rustc hard-links a unit's `out/` files from its incremental session, and a file with a
    /// name outside the deleted dirs frees nothing.
    freed: u64,
}

struct Unit {
    path: PathBuf,
    bytes: u64,
}

fn size(units: &[Unit]) -> u64 {
    units.iter().map(|unit| unit.bytes).sum()
}

fn sweep_target(target: &Path, context: &Basis, dry_run: bool) -> anyhow::Result<Outcome> {
    let profiles = profile_dirs(target)?;
    let lock_paths = profiles
        .iter()
        .flat_map(|profile| CARGO_LOCKS.iter().map(|name| profile.join(name)))
        .chain([target.join(TEST_BINS_LOCK)]);

    // Held until the sweep of this target dir is done, so no build starts under our feet.
    let mut held = Vec::new();
    for path in lock_paths {
        let file = match File::options().read(true).write(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("opening {}", path.display()));
            }
        };
        match file.try_lock() {
            Ok(()) => held.push(file),
            Err(TryLockError::WouldBlock) => return Ok(Outcome::Locked(path)),
            Err(TryLockError::Error(error)) => {
                return Err(error).with_context(|| format!("locking {}", path.display()));
            }
        }
    }

    // One graph per target dir, across profiles: a cross build's units depend on host units.
    let mut nodes = Vec::new();
    for (index, profile) in profiles.iter().enumerate() {
        for package in subdirs(&profile.join("build"))? {
            let Some(name) = package.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let name = name.to_owned();
            // Only hash dirs: the older layout's `build/<pkg>-<hash>/out` is not a unit.
            for path in subdirs(&package)?.into_iter().filter(|dir| is_hash(dir)) {
                let (newest, bytes) = measure(&path)?;
                let (fingerprint, parsed) = match own_fingerprint(&path) {
                    Ok((file, fingerprint)) => {
                        let parsed = read_unit(&path, &file, &name, context);
                        (Some(fingerprint), parsed)
                    }
                    Err(error) => (None, Err(error)),
                };
                let crate_name = crate_name(&path);
                nodes.push(Node {
                    unit: Unit { path, bytes },
                    profile: index,
                    crate_name,
                    newest,
                    fingerprint,
                    parsed,
                });
            }
        }
    }

    let dead = dead_units(&nodes);
    let deleted: Vec<bool> = nodes
        .iter()
        .zip(&dead)
        .map(|(node, &dead)| dead && node.parsed.is_ok() && node.newest < context.cutoff)
        .collect();
    let incremental = incremental_dirs(&profiles)?;
    let doomed = doomed_incremental(&nodes, &deleted, &incremental)?;

    let mut report = Report::default();
    for (node, dead) in nodes.into_iter().zip(dead) {
        match node.parsed {
            Err(error) => report.unreadable.push((node.unit, format!("{error:#}"))),
            Ok(_) if !dead => {}
            Ok(_) if node.newest >= context.cutoff => report.young.push(node.unit),
            Ok(_) => report.dead.push(node.unit),
        }
    }
    for (dir, doomed) in incremental.into_iter().zip(doomed) {
        match (doomed, dir.newest >= context.cutoff) {
            (false, _) => {}
            (true, true) => report.young.push(dir.unit),
            (true, false) => report.incremental.push(dir.unit),
        }
    }

    report.freed = freed_bytes(
        report
            .dead
            .iter()
            .chain(&report.incremental)
            .map(|unit| unit.path.as_path()),
    )?;
    if !dry_run {
        for unit in &report.dead {
            fs::remove_dir_all(&unit.path)
                .with_context(|| format!("deleting {}", unit.path.display()))?;
            // A package with no units left; fails, harmlessly, while it still has some.
            if let Some(parent) = unit.path.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
        for unit in &report.incremental {
            fs::remove_dir_all(&unit.path)
                .with_context(|| format!("deleting {}", unit.path.display()))?;
        }
    }
    drop(held);
    Ok(Outcome::Swept(report))
}

struct Node {
    unit: Unit,
    /// Which of the target dir's profile dirs it is in.
    profile: usize,
    /// The crate it compiles, from its depfile's name; what its incremental dir is named after.
    crate_name: Option<String>,
    /// The newest file in the unit, for the `--min-age` floor.
    newest: SystemTime,
    /// Its own fingerprint, as cargo writes it: 16 hex digits. Read even when the rest is not,
    /// so a unit that depends on an unreadable one still finds it.
    fingerprint: Option<String>,
    parsed: anyhow::Result<Parsed>,
}

/// What a unit's fingerprint and depfile say about it.
#[derive(Debug)]
struct Parsed {
    /// Its dependencies, by name and fingerprint.
    deps: Vec<(String, u64)>,
    /// It runs a build script, so it lives and dies with that script's unit (`deps[0]`).
    run: bool,
    /// It fails cargo's test on its own: a changed or missing source, or a dropped version.
    stale: bool,
}

/// The unit's own fingerprint file (`<kind>-<name>`) and the fingerprint in it.
fn own_fingerprint(dir: &Path) -> anyhow::Result<(String, String)> {
    let fingerprints = dir.join("fingerprint");
    let mut names = Vec::new();
    for entry in fs::read_dir(&fingerprints)
        .with_context(|| format!("reading {}", fingerprints.display()))?
    {
        let name = entry?.file_name();
        let Some(name) = name.to_str() else { continue };
        if !(name.ends_with(".json")
            || name.starts_with("dep-")
            || name.starts_with("output-")
            || name == "invoked.timestamp")
        {
            names.push(name.to_owned());
        }
    }
    let [name] = names.as_slice() else {
        bail!("expected one fingerprint file, found {}", names.len());
    };

    let hex = fs::read_to_string(fingerprints.join(name))?;
    let fingerprint = hex.trim().to_owned();
    if fingerprint.len() != 16 || !fingerprint.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{name} is not a fingerprint: {fingerprint:?}");
    }
    Ok((name.clone(), fingerprint))
}

fn read_unit(dir: &Path, name: &str, package: &str, context: &Basis) -> anyhow::Result<Parsed> {
    let fingerprints = dir.join("fingerprint");
    let json = fs::read_to_string(fingerprints.join(format!("{name}.json")))
        .with_context(|| format!("reading {name}.json"))?;
    let deps = parse_deps(&json).with_context(|| format!("parsing {name}.json"))?;

    let run = name.starts_with(RUN_PREFIX);
    if run {
        if deps.is_empty() {
            bail!("a build-script run with no build-script dependency");
        }
        return Ok(Parsed {
            deps,
            run,
            stale: false,
        });
    }

    let invoked = fs::metadata(fingerprints.join("invoked.timestamp"))
        .and_then(|metadata| metadata.modified())
        .context("reading invoked.timestamp")?;
    let depfile = depfile(dir)?;
    let text =
        fs::read_to_string(&depfile).with_context(|| format!("reading {}", depfile.display()))?;
    let mut stale = false;
    for source in parse_depfile(&text) {
        if let (Some(lock), Some(version)) = (context.lock, registry_version(&source, package))
            && !lock.contains(&(package.to_owned(), version))
        {
            stale = true;
            break;
        }
        let path = context.worktree.join(&source);
        match fs::metadata(&path).and_then(|metadata| metadata.modified()) {
            Ok(modified) if modified > invoked => stale = true,
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => stale = true,
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
        }
        if stale {
            break;
        }
    }
    Ok(Parsed { deps, run, stale })
}

/// `deps` from a fingerprint's JSON: `[pkg-id hash, name, public, fingerprint]` each.
fn parse_deps(json: &str) -> anyhow::Result<Vec<(String, u64)>> {
    #[derive(Deserialize)]
    struct Fingerprint {
        deps: Vec<(serde_json::Value, String, serde_json::Value, u64)>,
    }
    let fingerprint: Fingerprint = serde_json::from_str(json)?;
    Ok(fingerprint
        .deps
        .into_iter()
        .map(|(_, name, _, fingerprint)| (name, fingerprint))
        .collect())
}

/// `out/<crate>-<hash>.d`, or the only depfile in `out/` (a build script's has no hash).
fn depfile(dir: &Path) -> anyhow::Result<PathBuf> {
    let out = dir.join("out");
    let hash = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let mut found = Vec::new();
    for entry in fs::read_dir(&out).with_context(|| format!("reading {}", out.display()))? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "d") {
            found.push(path);
        }
    }
    let suffix = format!("-{hash}.d");
    if let Some(path) = found.iter().find(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(&suffix))
    }) {
        return Ok(path.clone());
    }
    match <[PathBuf; 1]>::try_from(found) {
        Ok([path]) => Ok(path),
        Err(found) => bail!("expected one depfile in out/, found {}", found.len()),
    }
}

/// Every prerequisite of every rule in a makefile depfile, with `\ ` unescaped.
fn parse_depfile(text: &str) -> BTreeSet<PathBuf> {
    let joined = text.replace("\\\n", " ");
    let mut sources = BTreeSet::new();
    for line in joined.lines() {
        if line.starts_with('#') {
            continue;
        }
        // `: ` and not `:`, so a Windows drive letter in the target is not the separator.
        let Some((_, prerequisites)) = line.split_once(": ") else {
            continue;
        };
        let mut current = String::new();
        let mut chars = prerequisites.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars.peek() == Some(&' ') => {
                    current.push(' ');
                    chars.next();
                }
                c if c.is_whitespace() => {
                    if !current.is_empty() {
                        sources.insert(PathBuf::from(std::mem::take(&mut current)));
                    }
                }
                c => current.push(c),
            }
        }
        if !current.is_empty() {
            sources.insert(PathBuf::from(current));
        }
    }
    sources
}

/// The version in a registry source path of `package`'s own:
/// `…/registry/src/<index>/<package>-<version>/…`.
fn registry_version(source: &Path, package: &str) -> Option<String> {
    let parts: Vec<_> = source
        .components()
        .filter_map(|part| match part {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    let at = parts
        .windows(2)
        .position(|pair| pair == ["registry", "src"])?;
    let version = parts
        .get(at + 3)?
        .strip_prefix(package)?
        .strip_prefix('-')?;
    version
        .starts_with(|c: char| c.is_ascii_digit())
        .then(|| version.to_owned())
}

/// How cargo prints a u64 fingerprint in a unit's fingerprint file: its little-endian bytes.
fn fingerprint_hex(fingerprint: u64) -> String {
    fingerprint
        .to_le_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Which nodes cargo could never reuse: stale on their own, or through a dependency.
fn dead_units(nodes: &[Node]) -> Vec<bool> {
    let mut by_fingerprint: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, node) in nodes.iter().enumerate() {
        if let Some(fingerprint) = &node.fingerprint {
            by_fingerprint
                .entry(fingerprint.as_str())
                .or_default()
                .push(index);
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Unvisited,
        Visiting,
        Done(bool),
    }

    fn visit(
        index: usize,
        nodes: &[Node],
        by_fingerprint: &HashMap<&str, Vec<usize>>,
        states: &mut [State],
    ) -> bool {
        match states[index] {
            State::Done(dead) => return dead,
            // Cargo's graph has no cycles; should a corrupt one, call the unit live.
            State::Visiting => return false,
            State::Unvisited => {}
        }
        // An unreadable unit is kept, and so are the units that depend on it.
        let Ok(parsed) = &nodes[index].parsed else {
            states[index] = State::Done(false);
            return false;
        };
        states[index] = State::Visiting;
        let mut dead = parsed.stale;
        // A build-script run is judged by its script unit alone.
        let deps = if parsed.run {
            &parsed.deps[..1]
        } else {
            &parsed.deps[..]
        };
        for (name, fingerprint) in deps {
            if dead {
                break;
            }
            match by_fingerprint.get(fingerprint_hex(*fingerprint).as_str()) {
                // Several units with one fingerprint: one live copy is enough.
                Some(matches) => {
                    dead = matches
                        .iter()
                        .all(|&dep| visit(dep, nodes, by_fingerprint, states));
                }
                // A build-script run's fingerprint is rewritten in place when the environment
                // it watches changes, so a stale edge to one says nothing about the unit; the
                // run's own script unit decides that.
                None if !parsed.run && name == BUILD_SCRIPT_DEP => {}
                None => dead = true,
            }
        }
        states[index] = State::Done(dead);
        dead
    }

    let mut states = vec![State::Unvisited; nodes.len()];
    (0..nodes.len())
        .map(|index| visit(index, nodes, &by_fingerprint, &mut states))
        .collect()
}

/// The crate a unit compiles: its depfile is `out/<crate>-<hash>.d`, or `out/<crate>.d` for a
/// build script. None for a build-script run, which has no depfile.
fn crate_name(dir: &Path) -> Option<String> {
    let hash = dir.file_name()?.to_str()?;
    let depfile = depfile(dir).ok()?;
    let stem = depfile.file_stem()?.to_str()?;
    let name = stem.strip_suffix(&format!("-{hash}")).unwrap_or(stem);
    Some(name.to_owned())
}

/// An `incremental/<crate>-<id>/` dir.
struct Incremental {
    unit: Unit,
    profile: usize,
    crate_name: String,
    newest: SystemTime,
}

fn incremental_dirs(profiles: &[PathBuf]) -> anyhow::Result<Vec<Incremental>> {
    let mut dirs = Vec::new();
    for (profile, dir) in profiles.iter().enumerate() {
        for path in subdirs(&dir.join("incremental"))? {
            let Some((crate_name, id)) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.rsplit_once('-'))
            else {
                continue;
            };
            if crate_name.is_empty()
                || id.is_empty()
                || !id.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                continue;
            }
            let crate_name = crate_name.to_owned();
            let (newest, bytes) = measure(&path)?;
            dirs.push(Incremental {
                unit: Unit { path, bytes },
                profile,
                crate_name,
                newest,
            });
        }
    }
    Ok(dirs)
}

/// Which incremental dirs go: those linked to units that all go, and, per crate, the unlinked
/// ones past the newest N, where N is how many of the crate's kept units have no link.
fn doomed_incremental(
    nodes: &[Node],
    deleted: &[bool],
    dirs: &[Incremental],
) -> anyhow::Result<Vec<bool>> {
    // Every file in a session dir (`<crate>-<id>/s-…/`), by identity.
    let mut by_file = HashMap::new();
    for (index, dir) in dirs.iter().enumerate() {
        for session in subdirs(&dir.unit.path)? {
            for file in file_ids(&session)? {
                by_file.insert(file, index);
            }
        }
    }

    let mut links: Vec<Vec<usize>> = vec![Vec::new(); dirs.len()];
    let mut linked = vec![false; nodes.len()];
    if !by_file.is_empty() {
        for (index, node) in nodes.iter().enumerate() {
            if let Some(dir) = file_ids(&node.unit.path.join("out"))?
                .into_iter()
                .find_map(|file| by_file.get(&file))
            {
                links[*dir].push(index);
                linked[index] = true;
            }
        }
    }

    // How many dirs each (profile, crate) may keep without a link.
    let mut room: HashMap<(usize, &str), usize> = HashMap::new();
    for ((node, &deleted), &linked) in nodes.iter().zip(deleted).zip(&linked) {
        if let (false, false, Some(name)) = (deleted, linked, &node.crate_name) {
            *room.entry((node.profile, name.as_str())).or_default() += 1;
        }
    }
    let mut unlinked: Vec<usize> = (0..dirs.len()).filter(|&i| links[i].is_empty()).collect();
    unlinked.sort_by(|&a, &b| dirs[b].newest.cmp(&dirs[a].newest));

    let mut doomed: Vec<bool> = links
        .iter()
        .map(|units| !units.is_empty() && units.iter().all(|&unit| deleted[unit]))
        .collect();
    for index in unlinked {
        let dir = &dirs[index];
        match room.get_mut(&(dir.profile, dir.crate_name.as_str())) {
            Some(left) if *left > 0 => *left -= 1,
            _ => doomed[index] = true,
        }
    }
    Ok(doomed)
}

/// What identifies a file across hard links: its device and inode.
type FileId = (u64, u64);

/// The identities of the files directly in `dir`; none when it does not exist. Without inodes
/// (Windows), none at all, so every incremental dir falls back to the count.
fn file_ids(dir: &Path) -> anyhow::Result<Vec<FileId>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", dir.display())),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let metadata = entry?.metadata()?;
        if metadata.is_file()
            && let Some(id) = file_id(&metadata)
        {
            ids.push(id);
        }
    }
    Ok(ids)
}

#[cfg(unix)]
fn file_id(metadata: &fs::Metadata) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    // Only a file with another name can link a unit to a session.
    (metadata.nlink() > 1).then(|| (metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
fn file_id(_: &fs::Metadata) -> Option<FileId> {
    None
}

/// `<target>/<profile>`, and `<target>/<triple>/<profile>` for cross builds.
fn profile_dirs(target: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let is_profile = |dir: &Path| dir.join("build").is_dir() || dir.join("incremental").is_dir();
    let mut profiles = Vec::new();
    for dir in subdirs(target)? {
        if NESTED.iter().any(|name| dir.ends_with(name)) {
            continue;
        }
        if is_profile(&dir) {
            profiles.push(dir);
        } else {
            profiles.extend(subdirs(&dir)?.into_iter().filter(|dir| is_profile(dir)));
        }
    }
    Ok(profiles)
}

/// The real directories (not symlinks) in `dir`, sorted; none when it does not exist.
fn subdirs(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", dir.display())),
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    Ok(dirs)
}

fn is_hash(dir: &Path) -> bool {
    dir.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The bytes deleting every dir in `dirs` frees: a file with more than one name counts once, and
/// only when all its names are in `dirs`.
fn freed_bytes<'a>(dirs: impl Iterator<Item = &'a Path>) -> anyhow::Result<u64> {
    let mut bytes = 0;
    // A multiply-linked file's size, link count, and the names of it found so far.
    let mut linked: HashMap<FileId, (u64, u64, u64)> = HashMap::new();
    let mut pending: Vec<PathBuf> = dirs.map(Path::to_path_buf).collect();
    while let Some(current) = pending.pop() {
        let entries =
            fs::read_dir(&current).with_context(|| format!("reading {}", current.display()))?;
        for entry in entries {
            let entry = entry?;
            let metadata = entry.metadata()?;
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if let Some(id) = file_id(&metadata) {
                linked
                    .entry(id)
                    .or_insert((metadata.len(), link_count(&metadata), 0))
                    .2 += 1;
            } else {
                bytes += metadata.len();
            }
        }
    }
    bytes += linked
        .values()
        .filter(|(_, links, seen)| seen >= links)
        .map(|(len, _, _)| len)
        .sum::<u64>();
    Ok(bytes)
}

#[cfg(unix)]
fn link_count(metadata: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    metadata.nlink()
}

#[cfg(not(unix))]
fn link_count(_: &fs::Metadata) -> u64 {
    1
}

/// The newest file mtime under `dir` and the files' total size. Directory mtimes do not count,
/// except that a unit with no files at all is as old as its own directory.
fn measure(dir: &Path) -> anyhow::Result<(SystemTime, u64)> {
    let mut newest = None;
    let mut bytes = 0;
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        let entries =
            fs::read_dir(&current).with_context(|| format!("reading {}", current.display()))?;
        for entry in entries {
            let entry = entry?;
            // Does not follow symlinks.
            let metadata = entry.metadata()?;
            if metadata.is_dir() {
                pending.push(entry.path());
            } else {
                newest = newest.max(Some(metadata.modified()?));
                bytes += metadata.len();
            }
        }
    }
    let newest = match newest {
        Some(newest) => newest,
        None => fs::metadata(dir)?.modified()?,
    };
    Ok((newest, bytes))
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    /// Units are built this many minutes ago, past the 30-minute floor.
    const BUILT: u32 = 60;
    /// Their sources were last edited before that.
    const EDITED: u32 = 120;

    /// Writes `contents` to `path`, last modified `minutes` ago.
    fn write(path: &Path, contents: &[u8], minutes: u32) -> anyhow::Result<()> {
        fs::create_dir_all(path.parent().context("no parent")?)?;
        fs::write(path, contents)?;
        File::options()
            .write(true)
            .open(path)?
            .set_modified(SystemTime::now() - MINUTE * minutes)?;
        Ok(())
    }

    /// A worktree with its sources and lockfile, and its target dir.
    struct Tree {
        dir: tempfile::TempDir,
    }

    impl Tree {
        fn new() -> anyhow::Result<Self> {
            let tree = Self {
                dir: tempfile::tempdir()?,
            };
            fs::create_dir_all(tree.target())?;
            Ok(tree)
        }

        fn worktree(&self) -> &Path {
            self.dir.path()
        }

        fn target(&self) -> PathBuf {
            self.dir.path().join("target")
        }

        /// A source file under the worktree, or at an absolute path in it for registry ones.
        fn source(&self, path: &str, minutes: u32) -> anyhow::Result<()> {
            write(&self.worktree().join(path), b"fn main() {}", minutes)
        }

        /// A compile unit `debug/build/<package>/<hash>/` built `BUILT` minutes ago from
        /// `sources` (relative to the worktree), with `deps` by fingerprint.
        fn unit(
            &self,
            package: &str,
            hash: &str,
            fingerprint: u64,
            deps: &[(&str, u64)],
            sources: &[&str],
        ) -> anyhow::Result<PathBuf> {
            self.unit_built(package, hash, fingerprint, deps, sources, BUILT)
        }

        fn unit_built(
            &self,
            package: &str,
            hash: &str,
            fingerprint: u64,
            deps: &[(&str, u64)],
            sources: &[&str],
            minutes: u32,
        ) -> anyhow::Result<PathBuf> {
            let dir = self.target().join("debug/build").join(package).join(hash);
            let name = format!("lib-{}", package.replace('-', "_"));
            self.fingerprint(&dir, &name, fingerprint, deps, minutes)?;
            write(&dir.join("fingerprint/invoked.timestamp"), b"", minutes)?;
            let crate_name = package.replace('-', "_");
            let target = dir.join(format!("out/lib{crate_name}-{hash}.rlib"));
            write(&target, &[0; 10], minutes)?;
            let mut depfile = format!("{}:", target.display());
            for source in sources {
                depfile.push(' ');
                depfile.push_str(&source.replace(' ', "\\ "));
            }
            depfile.push('\n');
            let depfile_path = dir.join(format!("out/{crate_name}-{hash}.d"));
            write(&depfile_path, depfile.as_bytes(), minutes)?;
            Ok(dir)
        }

        /// A build-script run unit, whose script unit has fingerprint `script`.
        fn run_unit(
            &self,
            package: &str,
            hash: &str,
            fingerprint: u64,
            script: u64,
        ) -> anyhow::Result<PathBuf> {
            let dir = self.target().join("debug/build").join(package).join(hash);
            let name = "run-build-script-build-script-build";
            self.fingerprint(
                &dir,
                name,
                fingerprint,
                &[(BUILD_SCRIPT_DEP, script)],
                BUILT,
            )?;
            write(&dir.join("run/invoked.timestamp"), b"", BUILT)?;
            write(&dir.join("out/generated.rs"), &[0; 10], BUILT)?;
            Ok(dir)
        }

        fn fingerprint(
            &self,
            dir: &Path,
            name: &str,
            fingerprint: u64,
            deps: &[(&str, u64)],
            minutes: u32,
        ) -> anyhow::Result<()> {
            let deps: Vec<_> = deps
                .iter()
                .map(|(dep, fingerprint)| serde_json::json!([1, dep, false, fingerprint]))
                .collect();
            let json = serde_json::json!({ "rustc": 1, "deps": deps }).to_string();
            let fingerprints = dir.join("fingerprint");
            write(
                &fingerprints.join(name),
                fingerprint_hex(fingerprint).as_bytes(),
                minutes,
            )?;
            write(
                &fingerprints.join(format!("{name}.json")),
                json.as_bytes(),
                minutes,
            )
        }

        /// An incremental dir `debug/incremental/<name>`, last written `minutes` ago, with one
        /// session holding a `metadata.rmeta`.
        fn incremental(&self, name: &str, minutes: u32) -> anyhow::Result<PathBuf> {
            let dir = self.target().join("debug/incremental").join(name);
            write(&dir.join("s-abc-def.lock"), b"", minutes)?;
            write(&dir.join("s-abc-def-ghi/metadata.rmeta"), &[1; 10], minutes)?;
            Ok(dir)
        }

        fn sweep(&self, lock: Option<&Lock>, dry_run: bool) -> anyhow::Result<Outcome> {
            let context = Basis {
                worktree: self.worktree(),
                lock,
                cutoff: SystemTime::now() - MINUTE * 30,
            };
            sweep_target(&self.target(), &context, dry_run)
        }

        /// The sweep's report, as unit paths relative to the target dir.
        fn report(&self, lock: Option<&Lock>, dry_run: bool) -> anyhow::Result<Names> {
            let Outcome::Swept(report) = self.sweep(lock, dry_run)? else {
                bail!("the target dir was reported locked");
            };
            let target = self.target();
            let names = |units: Vec<&Unit>| -> anyhow::Result<Vec<String>> {
                let mut names = Vec::new();
                for unit in units {
                    let name = unit.path.strip_prefix(&target)?;
                    names.push(name.to_string_lossy().replace('\\', "/"));
                }
                names.sort();
                Ok(names)
            };
            Ok(Names {
                dead: names(report.dead.iter().collect())?,
                incremental: names(report.incremental.iter().collect())?,
                young: names(report.young.iter().collect())?,
                unreadable: names(report.unreadable.iter().map(|(unit, _)| unit).collect())?,
                unreadable_bytes: report.unreadable.iter().map(|(unit, _)| unit.bytes).sum(),
            })
        }
    }

    #[derive(Debug, Default)]
    struct Names {
        dead: Vec<String>,
        incremental: Vec<String>,
        young: Vec<String>,
        unreadable: Vec<String>,
        unreadable_bytes: u64,
    }

    fn unit_path(package: &str, hash: &str) -> String {
        format!("debug/build/{package}/{hash}")
    }

    #[test]
    fn a_changed_or_missing_source_kills_a_unit() -> anyhow::Result<()> {
        let tree = Tree::new()?;
        tree.source("crates/a/src/lib.rs", EDITED)?;
        tree.source("crates/b/src/lib.rs", BUILT - 15)?;
        let fresh = tree.unit("a", "00000000000000aa", 1, &[], &["crates/a/src/lib.rs"])?;
        tree.unit("b", "00000000000000bb", 2, &[], &["crates/b/src/lib.rs"])?;
        tree.unit("c", "00000000000000cc", 3, &[], &["crates/c/src/gone.rs"])?;

        let names = tree.report(None, false)?;
        assert_eq!(
            names.dead,
            [
                unit_path("b", "00000000000000bb"),
                unit_path("c", "00000000000000cc")
            ]
        );
        assert!(fresh.exists());
        assert!(!tree.target().join("debug/build/b").exists());
        assert!(!tree.target().join("debug/build/c").exists());
        Ok(())
    }

    #[test]
    fn death_reaches_every_dependent() -> anyhow::Result<()> {
        let tree = Tree::new()?;
        tree.source("crates/base/src/lib.rs", BUILT - 15)?;
        tree.source("crates/mid/src/lib.rs", EDITED)?;
        tree.source("crates/top/src/lib.rs", EDITED)?;
        tree.source("crates/other/src/lib.rs", EDITED)?;
        tree.unit(
            "base",
            "000000000000000a",
            10,
            &[],
            &["crates/base/src/lib.rs"],
        )?;
        tree.unit(
            "mid",
            "000000000000000b",
            11,
            &[("base", 10)],
            &["crates/mid/src/lib.rs"],
        )?;
        tree.unit(
            "top",
            "000000000000000c",
            12,
            &[("mid", 11)],
            &["crates/top/src/lib.rs"],
        )?;
        // A dependency that matches no unit at all is gone.
        tree.unit(
            "other",
            "000000000000000d",
            13,
            &[("vanished", 99)],
            &["crates/other/src/lib.rs"],
        )?;

        assert_eq!(
            tree.report(None, true)?.dead,
            [
                unit_path("base", "000000000000000a"),
                unit_path("mid", "000000000000000b"),
                unit_path("other", "000000000000000d"),
                unit_path("top", "000000000000000c"),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_version_the_lockfile_dropped_is_dead() -> anyhow::Result<()> {
        let tree = Tree::new()?;
        let registry = tree
            .worktree()
            .join("cargo/registry/src/index.crates.io-1949cf8c6b5b557f");
        let old = registry.join("foo-1.0.0/src/lib.rs");
        let new = registry.join("foo-1.1.0/src/lib.rs");
        write(&old, b"", EDITED)?;
        write(&new, b"", EDITED)?;
        tree.source("crates/app/src/lib.rs", EDITED)?;
        tree.unit(
            "foo",
            "00000000000000f0",
            20,
            &[],
            &[old.to_str().context("path")?],
        )?;
        tree.unit(
            "foo",
            "00000000000000f1",
            21,
            &[],
            &[new.to_str().context("path")?],
        )?;
        tree.unit(
            "app",
            "00000000000000a0",
            22,
            &[("foo", 20)],
            &["crates/app/src/lib.rs"],
        )?;
        tree.unit(
            "app",
            "00000000000000a1",
            23,
            &[("foo", 21)],
            &["crates/app/src/lib.rs"],
        )?;

        let lock = parse_lock(
            "version = 4\n\n[[package]]\nname = \"foo\"\nversion = \"1.1.0\"\n\n\
             [[package]]\nname = \"app\"\nversion = \"0.1.0\"\n",
        )?;
        assert_eq!(
            tree.report(Some(&lock), true)?.dead,
            [
                unit_path("app", "00000000000000a0"),
                unit_path("foo", "00000000000000f0"),
            ]
        );
        // Without a lockfile, versions are not judged.
        assert!(tree.report(None, true)?.dead.is_empty());
        Ok(())
    }

    #[test]
    fn variants_that_differ_only_in_dependency_hashes_are_kept() -> anyhow::Result<()> {
        let tree = Tree::new()?;
        tree.source("crates/serde/src/lib.rs", EDITED)?;
        tree.source("crates/core/src/lib.rs", EDITED)?;
        tree.unit(
            "serde",
            "0000000000000051",
            30,
            &[],
            &["crates/serde/src/lib.rs"],
        )?;
        tree.unit(
            "serde",
            "0000000000000052",
            31,
            &[],
            &["crates/serde/src/lib.rs"],
        )?;
        tree.unit(
            "core",
            "00000000000000c1",
            32,
            &[("serde", 30)],
            &["crates/core/src/lib.rs"],
        )?;
        tree.unit(
            "core",
            "00000000000000c2",
            33,
            &[("serde", 31)],
            &["crates/core/src/lib.rs"],
        )?;

        let names = tree.report(None, false)?;
        assert!(names.dead.is_empty(), "{names:?}");
        assert_eq!(subdirs(&tree.target().join("debug/build/core"))?.len(), 2);
        Ok(())
    }

    #[test]
    fn a_dead_unit_inside_the_floor_is_kept() -> anyhow::Result<()> {
        let tree = Tree::new()?;
        tree.source("crates/a/src/lib.rs", 5)?;
        let dir = tree.unit_built(
            "a",
            "00000000000000aa",
            1,
            &[],
            &["crates/a/src/lib.rs"],
            10,
        )?;

        let names = tree.report(None, false)?;
        assert!(names.dead.is_empty());
        assert_eq!(names.young, [unit_path("a", "00000000000000aa")]);
        assert!(dir.exists());
        Ok(())
    }

    #[test]
    fn an_unreadable_unit_is_kept_and_reported() -> anyhow::Result<()> {
        let tree = Tree::new()?;
        tree.source("crates/a/src/lib.rs", EDITED)?;
        let garbled = tree.unit("a", "00000000000000a1", 1, &[], &["crates/a/src/lib.rs"])?;
        write(&garbled.join("fingerprint/lib-a.json"), b"{", BUILT)?;
        let no_depfile = tree.unit("a", "00000000000000a2", 2, &[], &["crates/a/src/lib.rs"])?;
        fs::remove_file(no_depfile.join("out/a-00000000000000a2.d"))?;
        // Half-written: nothing but an empty `out/`.
        let empty = tree.target().join("debug/build/a/00000000000000a3");
        fs::create_dir_all(empty.join("out"))?;
        // Depends on an unreadable unit, which is not reason enough to die.
        tree.unit(
            "b",
            "00000000000000b1",
            3,
            &[("a", 2)],
            &["crates/a/src/lib.rs"],
        )?;

        let names = tree.report(None, false)?;
        assert!(names.dead.is_empty(), "{names:?}");
        assert_eq!(
            names.unreadable,
            [
                unit_path("a", "00000000000000a1"),
                unit_path("a", "00000000000000a2"),
                unit_path("a", "00000000000000a3"),
            ]
        );
        // The rlib and the remaining files of the first two: their sizes are reported.
        assert!(names.unreadable_bytes > 20);
        assert!(garbled.exists() && no_depfile.exists() && empty.exists());
        Ok(())
    }

    #[test]
    fn a_build_script_run_follows_its_script_unit() -> anyhow::Result<()> {
        let tree = Tree::new()?;
        tree.source("crates/old/build.rs", BUILT - 15)?;
        tree.source("crates/new/build.rs", EDITED)?;
        tree.source("crates/lib/src/lib.rs", EDITED)?;
        tree.unit("old", "00000000000000a0", 40, &[], &["crates/old/build.rs"])?;
        tree.run_unit("old", "00000000000000a1", 41, 40)?;
        tree.unit("new", "00000000000000b0", 50, &[], &["crates/new/build.rs"])?;
        tree.run_unit("new", "00000000000000b1", 51, 50)?;
        // A run whose script unit is gone.
        tree.run_unit("gone", "00000000000000c1", 61, 60)?;
        // Depends on the dead run.
        tree.unit(
            "lib",
            "00000000000000d0",
            70,
            &[(BUILD_SCRIPT_DEP, 41)],
            &["crates/lib/src/lib.rs"],
        )?;
        // Recorded a run fingerprint since rewritten in place: says nothing either way.
        tree.unit(
            "lib",
            "00000000000000d1",
            71,
            &[(BUILD_SCRIPT_DEP, 999)],
            &["crates/lib/src/lib.rs"],
        )?;

        assert_eq!(
            tree.report(None, true)?.dead,
            [
                unit_path("gone", "00000000000000c1"),
                unit_path("lib", "00000000000000d0"),
                unit_path("old", "00000000000000a0"),
                unit_path("old", "00000000000000a1"),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_dry_run_lists_and_keeps_everything() -> anyhow::Result<()> {
        let tree = Tree::new()?;
        let dir = tree.unit("a", "00000000000000aa", 1, &[], &["crates/a/src/gone.rs"])?;
        assert_eq!(
            tree.report(None, true)?.dead,
            [unit_path("a", "00000000000000aa")]
        );
        assert!(dir.exists());
        Ok(())
    }

    #[test]
    fn leaves_a_locked_target_dir_alone() -> anyhow::Result<()> {
        let tree = Tree::new()?;
        let dir = tree.unit("a", "00000000000000aa", 1, &[], &["crates/a/src/gone.rs"])?;
        let incremental = tree.incremental("gone-1abc", BUILT)?;
        let lock_path = tree.target().join("debug/.cargo-lock");
        write(&lock_path, b"", BUILT)?;
        let lock = File::open(&lock_path)?;
        lock.lock()?;
        assert!(matches!(tree.sweep(None, false)?, Outcome::Locked(_)));
        assert!(dir.exists() && incremental.exists());
        Ok(())
    }

    #[test]
    fn leaves_what_is_not_a_unit_alone() -> anyhow::Result<()> {
        let tree = Tree::new()?;
        let target = tree.target();
        write(&target.join("debug/otd"), &[0; 10], BUILT)?;
        write(
            &target.join("debug/build/legacy-0000000000000000/out/gen.rs"),
            &[0; 10],
            BUILT,
        )?;
        // Not `<crate>-<id>`.
        write(
            &target.join("debug/incremental/scratch/s-x/dep-graph.bin"),
            &[0; 10],
            BUILT,
        )?;
        let names = tree.report(None, false)?;
        assert!(names.dead.is_empty() && names.unreadable.is_empty());
        assert!(names.incremental.is_empty());
        assert!(target.join("debug/incremental/scratch").exists());
        Ok(())
    }

    /// Hard-links the session's `metadata.rmeta` into the unit's `out/`, as rustc does.
    #[cfg(unix)]
    fn link(incremental: &Path, unit: &Path) -> anyhow::Result<()> {
        let name = unit
            .file_name()
            .and_then(|name| name.to_str())
            .context("unit name")?;
        fs::hard_link(
            incremental.join("s-abc-def-ghi/metadata.rmeta"),
            unit.join(format!("out/lib-{name}.rmeta")),
        )?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn an_incremental_dir_goes_with_its_unit() -> anyhow::Result<()> {
        let tree = Tree::new()?;
        tree.source("crates/a/src/lib.rs", EDITED)?;
        tree.source("crates/b/src/lib.rs", 5)?;
        let dead = tree.unit("a", "00000000000000a1", 1, &[], &["crates/a/src/gone.rs"])?;
        let live = tree.unit("a", "00000000000000a2", 2, &[], &["crates/a/src/lib.rs"])?;
        let young = tree.unit_built(
            "b",
            "00000000000000b1",
            3,
            &[],
            &["crates/b/src/lib.rs"],
            10,
        )?;
        let with_dead = tree.incremental("a-1dead", BUILT)?;
        let with_live = tree.incremental("a-2live", BUILT)?;
        let with_young = tree.incremental("b-3young", BUILT)?;
        link(&with_dead, &dead)?;
        link(&with_live, &live)?;
        link(&with_young, &young)?;
        // Unlinked, and the crate's one live unit already has its dir: no room left.
        let spare = tree.incremental("a-4spare", BUILT)?;

        let names = tree.report(None, false)?;
        assert_eq!(names.dead, [unit_path("a", "00000000000000a1")]);
        assert_eq!(
            names.incremental,
            ["debug/incremental/a-1dead", "debug/incremental/a-4spare"]
        );
        assert!(!with_dead.exists() && !spare.exists());
        // A dir whose unit is kept stays, whether the unit is live or merely young.
        assert!(with_live.exists() && with_young.exists());
        Ok(())
    }

    #[test]
    fn unlinked_incremental_dirs_keep_the_newest_per_kept_unit() -> anyhow::Result<()> {
        let tree = Tree::new()?;
        tree.source("crates/it/tests/it/main.rs", EDITED)?;
        tree.unit(
            "it",
            "0000000000000001",
            1,
            &[],
            &["crates/it/tests/it/main.rs"],
        )?;
        tree.unit(
            "it",
            "0000000000000002",
            2,
            &[],
            &["crates/it/tests/it/main.rs"],
        )?;
        tree.unit(
            "it",
            "0000000000000003",
            3,
            &[],
            &["crates/it/tests/it/gone.rs"],
        )?;
        let newest = tree.incremental("it-1aaa", BUILT)?;
        let newer = tree.incremental("it-2bbb", BUILT + 10)?;
        let oldest = tree.incremental("it-3ccc", BUILT + 20)?;
        // No unit left for the crate at all.
        tree.incremental("gone-4ddd", BUILT)?;
        // Past the crate's count, but inside the floor.
        let young = tree.incremental("other-5eee", 10)?;

        let names = tree.report(None, true)?;
        assert_eq!(
            names.incremental,
            ["debug/incremental/gone-4ddd", "debug/incremental/it-3ccc"]
        );
        assert_eq!(names.young, ["debug/incremental/other-5eee".to_owned()]);
        tree.report(None, false)?;
        assert!(newest.exists() && newer.exists() && young.exists());
        assert!(!oldest.exists());
        Ok(())
    }

    #[test]
    fn parses_a_depfile() {
        let text = "/t/out/a-1.d: src/lib.rs src/a\\ b.rs \\\n /abs/x.rs\n\n\
                    src/lib.rs:\n# env-dep:FOO=bar\n";
        let sources: Vec<_> = parse_depfile(text).into_iter().collect();
        assert_eq!(
            sources,
            [
                PathBuf::from("/abs/x.rs"),
                PathBuf::from("src/a b.rs"),
                PathBuf::from("src/lib.rs"),
            ]
        );
    }

    #[test]
    fn reads_a_registry_version() {
        let path = Path::new(
            "/h/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/serde-1.0.229/src/lib.rs",
        );
        assert_eq!(registry_version(path, "serde").as_deref(), Some("1.0.229"));
        // Another package's path, which merely shares a prefix.
        assert_eq!(registry_version(path, "ser"), None);
        assert_eq!(
            registry_version(Path::new("crates/serde/src/lib.rs"), "serde"),
            None
        );
    }

    /// A file hard-linked between two deleted dirs counts once; one with a name in a kept dir
    /// counts not at all.
    #[cfg(unix)]
    #[test]
    fn counts_a_hard_linked_file_once() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (unit, session, kept) = (
            dir.path().join("unit"),
            dir.path().join("session"),
            dir.path().join("kept"),
        );
        write(&unit.join("own"), &[1; 3], 0)?;
        write(&unit.join("shared"), &[1; 100], 0)?;
        fs::create_dir_all(&session)?;
        fs::hard_link(unit.join("shared"), session.join("shared"))?;
        write(&unit.join("pinned"), &[1; 1000], 0)?;
        fs::create_dir_all(&kept)?;
        fs::hard_link(unit.join("pinned"), kept.join("pinned"))?;

        let freed = freed_bytes([unit.as_path(), session.as_path()].into_iter())?;
        assert_eq!(freed, 103);
        Ok(())
    }

    #[test]
    fn writes_fingerprints_as_cargo_does() {
        // A real pair from a target dir: the dependency's u64 and its unit's fingerprint file.
        assert_eq!(
            fingerprint_hex(9_640_969_018_530_847_600),
            "70db13083e9acb85"
        );
    }

    #[test]
    fn reads_worktree_paths_from_porcelain() {
        let porcelain = "worktree /a b\nHEAD 1\nbranch refs/heads/main\n\nworktree /c\ndetached\n";
        assert_eq!(
            parse_worktrees(porcelain),
            vec![PathBuf::from("/a b"), PathBuf::from("/c")]
        );
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(human(10), "10 B");
        assert_eq!(human(1536), "1.5 KiB");
        assert_eq!(human(3 << 30), "3.0 GiB");
    }
}
