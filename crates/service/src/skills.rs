//! `repository.skills` and `repository.readSkill`: the skills on disk a run in a repository could
//! load, and one skill's files, read-only. And `skills.available`: the skills a chat's driver
//! loads, for the composer's `/` commands. And `skills.catalog`: every skill on this Mac
//! (how its copies differ is in [`crate::skill_copies`]).
//!
//! Discovery is pure over a primary checkout and a home folder, so tests use fixtures; the daemon
//! passes `$HOME`. A skill folder is served only when discovery lists it for the repository.

use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr as _;

use ot_api::domain::CheckoutKind;
use ot_api::domain::{CheckoutId, RepositoryId, SkillName, SkillVisibility};
use ot_api::{
    ApiError, CatalogSkill, DiscoveredSkill, RepositorySkills, RpcResult, SKILL_DEPTH_MAX,
    SKILL_FILE_MAX_BYTES, SKILL_FILES_MAX, SkillCatalog, SkillCopy, SkillEntry, SkillFileBody,
    SkillFileComparison, SkillFileContent, SkillFileEntry, SkillFolder, SkillFrontmatterField,
    SkillSource,
};
use sha2::{Digest as _, Sha256};

use crate::Service;
use crate::rpc::store_error;
use crate::skill_copies;

pub(crate) const SKILL_FILE: &str = "SKILL.md";

impl Service {
    pub(crate) async fn repository_skills(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<RepositorySkills> {
        let skills = self.discover_for(repository_id).await?;
        Ok(RepositorySkills {
            skills,
            scanned_at: self.now(),
        })
    }

    pub(crate) async fn read_repository_skill(
        &self,
        repository_id: RepositoryId,
        skill_path: String,
        file: Option<String>,
    ) -> RpcResult<SkillFolder> {
        let skills = self.discover_for(repository_id).await?;
        let skill = skills
            .into_iter()
            .find(|skill| skill.path == skill_path)
            .ok_or_else(|| ApiError::NotFound(format!("skill folder {skill_path}")))?;
        let file = file.unwrap_or_else(|| SKILL_FILE.to_owned());
        tokio::task::spawn_blocking(move || read_skill(Path::new(&skill.path), &file))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?
            .map_err(Into::into)
    }

    /// `skills.available`: the skills `driver` loads in `checkout_ids` and the user's home, those
    /// hidden in Settings marked.
    pub(crate) async fn available_skills(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
    ) -> RpcResult<Vec<SkillEntry>> {
        let (folders, roots, repository_id) = self.skill_roots(checkout_ids, &driver).await?;
        let hidden: HashSet<String> = self
            .store
            .resolve_hidden_skills(repository_id)
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|skill| skill.name.to_string())
            .collect();
        let home = ot_platform::home_dir();
        let mut skills =
            tokio::task::spawn_blocking(move || driver_skills(folders, &roots, home.as_deref()))
                .await
                .map_err(|err| ApiError::Internal(err.to_string()))?;
        for skill in &mut skills {
            skill.hidden = hidden.contains(&skill.slug);
        }
        Ok(skills)
    }

    /// `skills.read`: the body of one of those skills' SKILL.md, without its frontmatter.
    pub(crate) async fn available_skill_body(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
        slug: String,
    ) -> RpcResult<String> {
        let (folders, roots, _) = self.skill_roots(checkout_ids, &driver).await?;
        let home = ot_platform::home_dir();
        tokio::task::spawn_blocking(move || {
            driver_skill_body(folders, &roots, home.as_deref(), &slug)
        })
        .await
        .map_err(|err| ApiError::Internal(err.to_string()))?
        .map_err(Into::into)
    }

    /// Where `driver`'s skills are looked for, and the first checkout's repository.
    async fn skill_roots(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: &str,
    ) -> RpcResult<(DriverSkillFolders, Vec<PathBuf>, Option<RepositoryId>)> {
        let folders = DriverSkillFolders::of(driver)
            .ok_or_else(|| ApiError::Invalid(format!("unknown driver `{driver}`")))?;
        let mut roots: Vec<PathBuf> = Vec::new();
        let mut repository = None;
        for id in checkout_ids {
            let checkout = self
                .store
                .get_checkout(id)
                .await
                .map_err(store_error)?
                .ok_or_else(|| ApiError::NotFound(format!("checkout {id}")))?;
            repository.get_or_insert(checkout.repository_id);
            let root = PathBuf::from(checkout.path);
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        Ok((folders, roots, repository))
    }

    /// `skills.catalog`: every skill of every unarchived repository, the home and the plugins.
    pub(crate) async fn skill_catalog(&self) -> RpcResult<SkillCatalog> {
        let primaries = self.primary_checkouts().await?;
        let visibility = self
            .store
            .list_skill_visibility()
            .await
            .map_err(store_error)?;
        let home = ot_platform::home_dir();
        let skills =
            tokio::task::spawn_blocking(move || catalog(&primaries, home.as_deref(), &visibility))
                .await
                .map_err(|err| ApiError::Internal(err.to_string()))?;
        Ok(SkillCatalog {
            skills,
            scanned_at: self.now(),
        })
    }

    /// `skills.compareCopies`: how one file differs between two of a skill's copies.
    pub(crate) async fn compare_skill_copies(
        &self,
        name: String,
        from: String,
        to: String,
        file: Option<String>,
    ) -> RpcResult<SkillFileComparison> {
        let primaries = self.primary_checkouts().await?;
        let home = ot_platform::home_dir();
        let file = file.unwrap_or_else(|| SKILL_FILE.to_owned());
        tokio::task::spawn_blocking(move || {
            let copies = find_copies(&primaries, home.as_deref())
                .remove(&name)
                .ok_or_else(|| ApiError::NotFound(format!("skill {name}")))?;
            for folder in [&from, &to] {
                if !copies.iter().any(|(_, copy)| copy.path == *folder) {
                    return Err(ApiError::NotFound(format!(
                        "{folder} is not a copy of skill {name}"
                    )));
                }
            }
            skill_copies::compare_file(name, from, to, file)
        })
        .await
        .map_err(|err| ApiError::Internal(err.to_string()))?
        .map_err(Into::into)
    }

    /// The primary checkout of every unarchived repository that has one.
    async fn primary_checkouts(&self) -> RpcResult<Vec<(RepositoryId, PathBuf)>> {
        let mut checkouts = self.store.list_checkouts(None).await.map_err(store_error)?;
        checkouts.retain(|checkout| checkout.kind == CheckoutKind::Primary);
        Ok(self
            .store
            .list_repositories(false)
            .await
            .map_err(store_error)?
            .into_iter()
            .filter_map(|repository| {
                let primary = checkouts
                    .iter()
                    .find(|c| c.repository_id == repository.id)?;
                Some((repository.id, PathBuf::from(&primary.path)))
            })
            .collect())
    }

    async fn discover_for(&self, repository_id: RepositoryId) -> RpcResult<Vec<DiscoveredSkill>> {
        self.store
            .get_repository(repository_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("repository {repository_id}")))?;
        let primary = self
            .store
            .list_checkouts(Some(repository_id))
            .await
            .map_err(store_error)?
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
            .map(|checkout| PathBuf::from(checkout.path));
        let home = ot_platform::home_dir();
        tokio::task::spawn_blocking(move || discover(primary.as_deref(), home.as_deref()))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()).into())
    }
}

/// Every skill a run in a repository with this primary checkout could load, in source order.
pub(crate) fn discover(primary: Option<&Path>, home: Option<&Path>) -> Vec<DiscoveredSkill> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    if let Some(primary) = primary {
        scan_shared(primary, SkillSource::Repository, &mut seen, &mut found);
    }
    if let Some(home) = home {
        scan_shared(home, SkillSource::Mac, &mut seen, &mut found);
        scan_plugins(primary, home, &mut seen, &mut found);
    }
    found
}

/// Scans the `.claude/skills` and `.agents/skills` of a checkout or the home.
fn scan_shared(
    root: &Path,
    source: SkillSource,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<DiscoveredSkill>,
) {
    for dir in [".claude/skills", ".agents/skills"] {
        scan(&root.join(dir), source, None, seen, out);
    }
}

/// Scans the plugins that apply to `primary`.
fn scan_plugins(
    primary: Option<&Path>,
    home: &Path,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<DiscoveredSkill>,
) {
    for (plugin, install) in plugins(primary, Some(home)) {
        scan(
            &install.join("skills"),
            SkillSource::Plugin,
            Some(&plugin),
            seen,
            out,
        );
    }
}

/// Every skill in the repositories' primary checkouts, the home and the plugins, one entry per
/// name, by name.
pub(crate) fn catalog(
    primaries: &[(RepositoryId, PathBuf)],
    home: Option<&Path>,
    visibility: &[SkillVisibility],
) -> Vec<CatalogSkill> {
    find_copies(primaries, home)
        .into_iter()
        .map(|(name, found)| catalog_skill(name, found, visibility))
        .collect()
}

/// Every copy of every skill, by name: repositories' first, then the home's, then plugins'. Each
/// is with the repository it belongs to.
fn find_copies(
    primaries: &[(RepositoryId, PathBuf)],
    home: Option<&Path>,
) -> BTreeMap<String, Vec<(Option<RepositoryId>, DiscoveredSkill)>> {
    let mut mac = Vec::new();
    let mut mac_seen = HashSet::new();
    if let Some(home) = home {
        scan_shared(home, SkillSource::Mac, &mut mac_seen, &mut mac);
        scan_plugins(None, home, &mut mac_seen, &mut mac);
    }
    let mut found: Vec<(Option<RepositoryId>, DiscoveredSkill)> = Vec::new();
    for (id, primary) in primaries {
        let mut skills = Vec::new();
        // Each repository starts afresh: one that links to a folder elsewhere still carries it.
        scan_shared(
            primary,
            SkillSource::Repository,
            &mut HashSet::new(),
            &mut skills,
        );
        if let Some(home) = home {
            // Past the plugins already found, only this project's own are left.
            scan_plugins(Some(primary), home, &mut mac_seen.clone(), &mut skills);
        }
        found.extend(skills.into_iter().map(|skill| (Some(*id), skill)));
    }
    found.extend(mac.into_iter().map(|skill| (None, skill)));
    found.sort_by_key(|(_, skill)| match skill.source {
        SkillSource::Repository => 0,
        SkillSource::Mac => 1,
        SkillSource::Plugin => 2,
    });

    let mut by_name: BTreeMap<String, Vec<(Option<RepositoryId>, DiscoveredSkill)>> =
        BTreeMap::new();
    for (id, skill) in found {
        by_name
            .entry(skill.name.clone())
            .or_default()
            .push((id, skill));
    }
    by_name
}

fn catalog_skill(
    name: String,
    found: Vec<(Option<RepositoryId>, DiscoveredSkill)>,
    visibility: &[SkillVisibility],
) -> CatalogSkill {
    let setting = visibility.iter().find(|v| v.name.as_str() == name);
    let description = found.iter().find_map(|(_, s)| s.description.clone());
    let valid_name = SkillName::from_str(&name).is_ok();
    let mut repository_ids = Vec::new();
    let mut copies = Vec::new();
    for (repository_id, skill) in found {
        if let Some(id) = repository_id
            && skill.source == SkillSource::Repository
            && !repository_ids.contains(&id)
        {
            repository_ids.push(id);
        }
        let folder = Path::new(&skill.path);
        let (files, truncated) =
            list_files(&ot_platform::files::canonicalize(folder).unwrap_or_else(|_| folder.into()));
        copies.push(SkillCopy {
            source: skill.source,
            repository_id,
            plugin: skill.plugin,
            path: skill.path,
            files,
            truncated,
        });
    }
    let differs = copies_differ(&copies);
    CatalogSkill {
        differs,
        differences: differs.then(|| skill_copies::differences(&copies)),
        name,
        valid_name,
        description,
        copies,
        repository_ids,
        hidden_globally: setting.is_some_and(|v| v.hidden_globally),
        repository_overrides: setting.map_or_else(Vec::new, |v| v.repository_overrides.clone()),
    }
}

/// Whether the copies' listed files differ. The contents are read only when the lists agree.
fn copies_differ(copies: &[SkillCopy]) -> bool {
    let Some((first, rest)) = copies.split_first() else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    if rest.iter().any(|copy| copy.files != first.files) {
        return true;
    }
    let hash = content_hash(first);
    rest.iter().any(|copy| content_hash(copy) != hash)
}

/// A hash of a copy's files: each one's path, then its contents.
fn content_hash(copy: &SkillCopy) -> [u8; 32] {
    let mut hash = Sha256::new();
    for file in &copy.files {
        hash.update(file.path.as_bytes());
        hash.update([0]);
        let path = Path::new(&copy.path).join(&file.path);
        // Hashed on its own, so each file adds a fixed length. An unreadable one counts as empty.
        let mut content = Sha256::new();
        if let Ok(mut open) = std::fs::File::open(path) {
            let _ = std::io::copy(&mut open, &mut content);
        }
        hash.update(content.finalize());
    }
    hash.finalize().into()
}

/// The skill folders one agent CLI loads, relative to a checkout and to the user's home.
///
/// - `claude` (Claude Code): `.claude/skills` in the checkout, `~/.claude/skills`, and the enabled
///   Claude Code plugins' `skills/` folders (as `plugin:skill`).
/// - `codex`: `.agents/skills` in the checkout, `~/.agents/skills`, and `~/.codex/skills`
///   (`$CODEX_HOME/skills`, the older user folder).
/// - `cursor`: `.cursor/skills`, `.agents/skills` and `.claude/skills` in the checkout, and the same
///   three under the home.
/// - `opencode`, and `local` (which runs OpenCode): `.opencode/skills`, `.claude/skills` and
///   `.agents/skills` in the checkout;
///   `~/.config/opencode/skills`, `~/.claude/skills` and `~/.agents/skills`.
/// - `copilot` (GitHub Copilot CLI): `.github/skills`, `.claude/skills` and `.agents/skills` in the
///   checkout; `~/.copilot/skills`, `~/.claude/skills` and `~/.agents/skills`.
/// - `antigravity`: `.agent/skills` in the checkout and `~/.gemini/antigravity/skills`.
/// - `pi`: `.agents/skills` in the checkout (its `.pi/skills` is left out: a run passes
///   `--no-approve`), and `~/.pi/agent/skills` and `~/.agents/skills`.
/// - `goose`: `.agents/skills`, `.goose/skills` and `.claude/skills` in the checkout;
///   `~/.agents/skills`, `~/.config/goose/skills`, `~/.claude/skills` and `~/.config/agents/skills`.
/// - `cline`: `.clinerules/skills`, `.cline/skills`, `.claude/skills` and `.agents/skills` in the
///   checkout; `~/.cline/skills` and `~/.agents/skills`.
/// - `hermes`: `.agents/skills` in the checkout, `~/.agents/skills` and `~/.hermes/skills`.
/// - `grok`: the shared `.agents/skills` in the checkout and `~/.agents/skills`.
///
/// Within a driver, earlier folders win a duplicate slug.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DriverSkillFolders {
    checkout: &'static [&'static str],
    home: &'static [&'static str],
    claude_plugins: bool,
}

impl DriverSkillFolders {
    /// The folders of a driver by its id (`ot_agents::Drivers`), or `None` for an unknown one.
    pub(crate) fn of(driver: &str) -> Option<Self> {
        let (checkout, home, claude_plugins): (
            &'static [&'static str],
            &'static [&'static str],
            bool,
        ) = match driver {
            "claude" => (&[".claude/skills"], &[".claude/skills"], true),
            // `otd --scripted-driver`: the checkout's only, so a sandbox lists no one's own.
            "scripted" | "scripted-b" => (&[".agents/skills"], &[], false),
            "codex" => (
                &[".agents/skills"],
                &[".agents/skills", ".codex/skills"],
                false,
            ),
            "cursor" => (
                &[".cursor/skills", ".agents/skills", ".claude/skills"],
                &[".cursor/skills", ".agents/skills", ".claude/skills"],
                false,
            ),
            "opencode" | "local" => (
                &[".opencode/skills", ".claude/skills", ".agents/skills"],
                &[
                    ".config/opencode/skills",
                    ".claude/skills",
                    ".agents/skills",
                ],
                false,
            ),
            "copilot" => (
                &[".github/skills", ".claude/skills", ".agents/skills"],
                &[".copilot/skills", ".claude/skills", ".agents/skills"],
                false,
            ),
            "antigravity" => (&[".agent/skills"], &[".gemini/antigravity/skills"], false),
            "pi" => (
                &[".agents/skills"],
                &[".pi/agent/skills", ".agents/skills"],
                false,
            ),
            "goose" => (
                &[".agents/skills", ".goose/skills", ".claude/skills"],
                &[
                    ".agents/skills",
                    ".config/goose/skills",
                    ".claude/skills",
                    ".config/agents/skills",
                ],
                false,
            ),
            "cline" => (
                &[
                    ".clinerules/skills",
                    ".cline/skills",
                    ".claude/skills",
                    ".agents/skills",
                ],
                &[".cline/skills", ".agents/skills"],
                false,
            ),
            "hermes" => (
                &[".agents/skills"],
                &[".agents/skills", ".hermes/skills"],
                false,
            ),
            "grok" => (&[".agents/skills"], &[".agents/skills"], false),
            _ => return None,
        };
        Some(Self {
            checkout,
            home,
            claude_plugins,
        })
    }
}

/// The skills a driver with `folders` loads: every checkout in `checkouts` (in order), then the
/// home, then (for Claude) its plugins. The first skill with a slug wins; sorted by slug.
pub(crate) fn driver_skills(
    folders: DriverSkillFolders,
    checkouts: &[PathBuf],
    home: Option<&Path>,
) -> Vec<SkillEntry> {
    driver_skills_by_slug(folders, checkouts, home)
        .into_values()
        .map(|skill| SkillEntry {
            slug: skill.name,
            description: skill.description,
            source: skill.source,
            hidden: false,
        })
        .collect()
}

/// The body of the skill `slug`'s SKILL.md, without its frontmatter.
fn driver_skill_body(
    folders: DriverSkillFolders,
    checkouts: &[PathBuf],
    home: Option<&Path>,
    slug: &str,
) -> Result<String, ApiError> {
    let skill = driver_skills_by_slug(folders, checkouts, home)
        .remove(slug)
        .ok_or_else(|| ApiError::NotFound(format!("skill {slug}")))?;
    let content = describe(Path::new(&skill.skill_file), SKILL_FILE.to_owned(), true)?;
    match content.body {
        SkillFileBody::Text { text } => Ok(without_frontmatter(&text).to_owned()),
        _ => Err(ApiError::Invalid(format!(
            "the SKILL.md of {slug} is not text, or too large to insert"
        ))),
    }
}

/// `text` without its leading `---` block and the blank lines around what is left.
fn without_frontmatter(text: &str) -> &str {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next().filter(|line| line.trim_end() == "---") else {
        return text.trim();
    };
    let mut end = first.len();
    for line in lines {
        end += line.len();
        if line.trim_end() == "---" {
            return text[end..].trim_start_matches(['\n', '\r']).trim_end();
        }
    }
    text.trim()
}

/// Each skill `driver` loads, by slug: the first found wins.
fn driver_skills_by_slug(
    folders: DriverSkillFolders,
    checkouts: &[PathBuf],
    home: Option<&Path>,
) -> BTreeMap<String, DiscoveredSkill> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for checkout in checkouts {
        for dir in folders.checkout {
            let root = checkout.join(dir);
            scan(&root, SkillSource::Repository, None, &mut seen, &mut found);
        }
    }
    if let Some(home) = home {
        for dir in folders.home {
            scan(
                &home.join(dir),
                SkillSource::Mac,
                None,
                &mut seen,
                &mut found,
            );
        }
        if folders.claude_plugins {
            for (plugin, install) in plugins(checkouts.first().map(PathBuf::as_path), Some(home)) {
                scan(
                    &install.join("skills"),
                    SkillSource::Plugin,
                    Some(&plugin),
                    &mut seen,
                    &mut found,
                );
            }
        }
    }
    let mut by_slug: BTreeMap<String, DiscoveredSkill> = BTreeMap::new();
    for skill in found {
        if skill.name.is_empty() || skill.name.chars().any(char::is_whitespace) {
            continue;
        }
        by_slug.entry(skill.name.clone()).or_insert(skill);
    }
    by_slug
}

/// The installed plugins that apply to `primary`: `(plugin name, install path)`.
fn plugins(primary: Option<&Path>, home: Option<&Path>) -> Vec<(String, PathBuf)> {
    let Some(home) = home else {
        return Vec::new();
    };
    let read = |path: PathBuf| -> Option<serde_json::Value> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    };
    let Some(index) = read(home.join(".claude/plugins/installed_plugins.json")) else {
        return Vec::new();
    };
    let settings = read(home.join(".claude/settings.json"));
    let primary_canonical = primary.and_then(|path| ot_platform::files::canonicalize(path).ok());
    let same_project = |project: &str| {
        let project = Path::new(project);
        primary.is_some_and(|primary| project == primary)
            || primary_canonical.as_ref().is_some_and(|primary| {
                ot_platform::files::canonicalize(project).ok().as_ref() == Some(primary)
            })
    };
    let Some(plugins) = index.get("plugins").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, installs) in plugins {
        let disabled = settings
            .as_ref()
            .and_then(|s| s.get("enabledPlugins"))
            .and_then(|e| e.get(key))
            .and_then(serde_json::Value::as_bool)
            == Some(false);
        if disabled {
            continue;
        }
        let name = key.split('@').next().unwrap_or(key).to_owned();
        for install in installs.as_array().into_iter().flatten() {
            let applies = match install.get("scope").and_then(|v| v.as_str()) {
                Some("user") => true,
                Some("project") => install
                    .get("projectPath")
                    .and_then(|v| v.as_str())
                    .is_some_and(same_project),
                _ => false,
            };
            if let Some(path) = install
                .get("installPath")
                .and_then(|v| v.as_str())
                .filter(|_| applies)
            {
                out.push((name.clone(), PathBuf::from(path)));
            }
        }
    }
    out
}

fn scan(
    root: &Path,
    source: SkillSource,
    plugin: Option<&str>,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<DiscoveredSkill>,
) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    for dir in dirs {
        let skill_file = dir.join(SKILL_FILE);
        let (Ok(canonical), true) = (ot_platform::files::canonicalize(&dir), skill_file.is_file())
        else {
            continue;
        };
        if !canonical.is_dir() || !seen.insert(canonical) {
            continue;
        }
        let text = std::fs::read(&skill_file)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .unwrap_or_default();
        let fields = frontmatter(&text);
        let field = |key: &str| {
            fields
                .iter()
                .find(|f| f.key == key)
                .map(|f| f.value.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let folder = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let base = field("name").unwrap_or(folder);
        let name = match plugin {
            Some(plugin) => format!("{plugin}:{base}"),
            None => base,
        };
        out.push(DiscoveredSkill {
            valid_name: SkillName::from_str(&name).is_ok(),
            name,
            description: field("description"),
            source,
            path: dir.to_string_lossy().into_owned(),
            skill_file: skill_file.to_string_lossy().into_owned(),
            plugin: plugin.map(str::to_owned),
        });
    }
}

/// The `key: value` fields of a leading `---` block: quoted values unquoted, a folded or literal
/// block (`>`, `|`) or indented continuation joined. Not a full YAML parser.
pub(crate) fn frontmatter(text: &str) -> Vec<SkillFrontmatterField> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Vec::new();
    }
    let mut fields: Vec<(String, Vec<String>, bool)> = Vec::new();
    for line in lines {
        if line.trim_end() == "---" {
            break;
        }
        // A YAML comment, not the rest of the field above it.
        if line.starts_with('#') {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented && let Some((key, value)) = line.split_once(':') {
            let key = key.trim();
            if !key.is_empty() && !key.contains(' ') {
                let value = value.trim();
                let block = matches!(value.chars().next(), Some('>' | '|'));
                let first = if block {
                    String::new()
                } else {
                    value.to_owned()
                };
                fields.push((key.to_owned(), vec![first], block && value.starts_with('|')));
                continue;
            }
        }
        if let Some((_, parts, _)) = fields.last_mut() {
            parts.push(line.trim().to_owned());
        }
    }
    fields
        .into_iter()
        .map(|(key, parts, literal)| {
            let joined = if literal {
                parts.join("\n")
            } else {
                parts
                    .iter()
                    .filter(|p| !p.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            SkillFrontmatterField {
                key,
                value: unquote(joined.trim()),
            }
        })
        .collect()
}

fn unquote(value: &str) -> String {
    for quote in ['"', '\''] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            return value[1..value.len() - 1].to_owned();
        }
    }
    value.to_owned()
}

/// UTF-8 text without a NUL byte, or `None`.
pub(crate) fn as_text(bytes: Vec<u8>) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn count_lines(text: &str) -> u32 {
    u32::try_from(text.lines().count()).unwrap_or(u32::MAX)
}

/// Lists `folder` and reads `file` (relative) from it, refusing a file outside the folder.
pub(crate) fn read_skill(folder: &Path, file: &str) -> Result<SkillFolder, ApiError> {
    let (root, target) = resolve_file(folder, file)?;
    let (files, truncated) = list_files(&root);
    let content = describe(&target, file.replace('\\', "/"), true)?;
    let frontmatter = std::fs::read(root.join(SKILL_FILE))
        .ok()
        .and_then(as_text)
        .map(|text| frontmatter(&text))
        .unwrap_or_default();
    Ok(SkillFolder {
        path: folder.to_string_lossy().into_owned(),
        files,
        truncated,
        frontmatter,
        file: content,
    })
}

/// The canonical paths of a skill's `folder` and of `file` (relative) in it, refusing a file
/// outside the folder.
pub(crate) fn resolve_file(folder: &Path, file: &str) -> Result<(PathBuf, PathBuf), ApiError> {
    let root = ot_platform::files::canonicalize(folder)
        .map_err(|err| ApiError::NotFound(format!("skill folder {}: {err}", folder.display())))?;
    let relative = Path::new(file);
    if file.is_empty()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(ApiError::Invalid(format!(
            "`{file}` is not a path inside the skill folder"
        )));
    }
    let target = ot_platform::files::canonicalize(root.join(relative))
        .map_err(|_| ApiError::NotFound(format!("file {file}")))?;
    if !target.starts_with(&root) {
        return Err(ApiError::Invalid(format!(
            "`{file}` leaves the skill folder"
        )));
    }
    if !target.is_file() {
        return Err(ApiError::NotFound(format!("file {file}")));
    }
    Ok((root, target))
}

fn describe(path: &Path, rel: String, keep_text: bool) -> Result<SkillFileContent, ApiError> {
    let bytes = std::fs::metadata(path)
        .map_err(|err| ApiError::Internal(format!("{rel}: {err}")))?
        .len();
    if bytes > SKILL_FILE_MAX_BYTES {
        return Ok(SkillFileContent {
            path: rel,
            bytes,
            lines: None,
            body: SkillFileBody::TooLarge,
        });
    }
    let data = std::fs::read(path).map_err(|err| ApiError::Internal(format!("{rel}: {err}")))?;
    Ok(match as_text(data) {
        Some(text) => SkillFileContent {
            path: rel,
            bytes,
            lines: Some(count_lines(&text)),
            body: if keep_text {
                SkillFileBody::Text { text }
            } else {
                SkillFileBody::Text {
                    text: String::new(),
                }
            },
        },
        None => SkillFileContent {
            path: rel,
            bytes,
            lines: None,
            body: SkillFileBody::NotPreviewable,
        },
    })
}

/// The files below `root` (dot entries and symlinks skipped, bounded), `SKILL.md` first.
fn list_files(root: &Path) -> (Vec<SkillFileEntry>, bool) {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    let mut truncated = false;
    let mut stack = vec![(root.to_path_buf(), String::new(), 0usize)];
    while let Some((dir, prefix, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if name.starts_with('.') || kind.is_symlink() {
                continue;
            }
            let rel = format!("{prefix}{name}");
            if kind.is_dir() {
                if depth + 1 < SKILL_DEPTH_MAX {
                    stack.push((entry.path(), format!("{rel}/"), depth + 1));
                }
            } else if kind.is_file() {
                found.push((rel, entry.path()));
            }
        }
    }
    found.sort_by(|a, b| (a.0 != SKILL_FILE, &a.0).cmp(&(b.0 != SKILL_FILE, &b.0)));
    if found.len() > SKILL_FILES_MAX {
        found.truncate(SKILL_FILES_MAX);
        truncated = true;
    }
    let files = found
        .into_iter()
        .filter_map(|(rel, path)| {
            describe(&path, rel, false).ok().map(|c| SkillFileEntry {
                path: c.path,
                bytes: c.bytes,
                lines: c.lines,
            })
        })
        .collect();
    (files, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn every_standard_driver_has_skill_folders() {
        for driver in ot_agents::Drivers::standard().capabilities() {
            assert!(
                DriverSkillFolders::of(&driver.id).is_some(),
                "no skill folders for driver `{}`",
                driver.id
            );
        }
        assert!(DriverSkillFolders::of("nope").is_none());
    }

    #[test]
    fn driver_skills_reads_the_drivers_folders_and_the_checkout_wins() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (first, second, home) = (
            dir.path().join("first"),
            dir.path().join("second"),
            dir.path().join("home"),
        );
        skill(
            &first.join(".claude/skills"),
            "review",
            "---\nname: review\ndescription: Mine\n---\n",
        );
        skill(
            &second.join(".claude/skills"),
            "review",
            "---\nname: review\ndescription: Theirs\n---\n",
        );
        skill(
            &second.join(".claude/skills"),
            "ship",
            "---\ndescription: Ship it\n---\n",
        );
        skill(
            &first.join(".agents/skills"),
            "codex-only",
            "---\nname: codex-only\n---\n",
        );
        skill(
            &home.join(".claude/skills"),
            "review",
            "---\nname: review\ndescription: Home\n---\n",
        );
        skill(
            &home.join(".claude/skills"),
            "bad",
            "---\nname: two words\n---\n",
        );
        skill(
            &home.join(".codex/skills"),
            "legacy",
            "---\nname: legacy\n---\n",
        );

        let claude = DriverSkillFolders::of("claude").expect("claude");
        let got = driver_skills(claude, &[first.clone(), second.clone()], Some(&home));
        let slugs: Vec<_> = got.iter().map(|s| s.slug.as_str()).collect();
        assert_eq!(slugs, ["review", "ship"]);
        assert_eq!(got[0].description.as_deref(), Some("Mine"));
        assert_eq!(got[0].source, SkillSource::Repository);
        assert_eq!(got[1].description.as_deref(), Some("Ship it"));

        let codex = DriverSkillFolders::of("codex").expect("codex");
        let got = driver_skills(codex, &[first], Some(&home));
        let slugs: Vec<_> = got.iter().map(|s| (s.slug.as_str(), s.source)).collect();
        assert_eq!(
            slugs,
            [
                ("codex-only", SkillSource::Repository),
                ("legacy", SkillSource::Mac)
            ]
        );
    }

    #[test]
    fn a_skill_body_is_read_without_its_frontmatter() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        skill(
            &repo.join(".claude/skills"),
            "review",
            "---\nname: review\ndescription: Mine\n---\n\n# Review\n\nRead the diff.\n",
        );
        let claude = DriverSkillFolders::of("claude").expect("claude");
        let body = driver_skill_body(claude, std::slice::from_ref(&repo), None, "review");
        assert_eq!(body.expect("body"), "# Review\n\nRead the diff.");
        let claude = DriverSkillFolders::of("claude").expect("claude");
        assert!(driver_skill_body(claude, &[repo], None, "../review").is_err());
        assert_eq!(without_frontmatter("no block\n"), "no block");
        assert_eq!(without_frontmatter("---\nunclosed"), "---\nunclosed");
    }

    fn skill(dir: &Path, folder: &str, body: &str) {
        let d = dir.join(folder);
        fs::create_dir_all(&d).expect("mkdir");
        fs::write(d.join(SKILL_FILE), body).expect("write");
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        repo: PathBuf,
        home: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = ot_platform::files::canonicalize(dir.path()).expect("canonical");
        let (repo, home) = (root.join("repo"), root.join("home"));
        skill(
            &repo.join(".agents/skills"),
            "loop",
            "---\nname: ot-loop\ndescription: >\n  Drive a plan\n  to a PR.\n---\n# Loop\n",
        );
        fs::create_dir_all(repo.join(".claude/skills")).expect("mkdir");
        ot_platform::files::link_folder(
            &repo.join(".agents/skills/loop"),
            &repo.join(".claude/skills/loop"),
        )
        .expect("symlink");
        skill(
            &repo.join(".claude/skills"),
            "plain",
            "No frontmatter here\n",
        );
        skill(
            &repo.join(".claude/skills"),
            ".hidden",
            "---\nname: x\n---\n",
        );
        skill(
            &home.join(".claude/skills"),
            "Bad Name",
            "---\nname: Bad Name\ndescription: \"quoted\"\n---\n",
        );
        skill(
            &home.join(".agents/skills"),
            "plain",
            "---\nname: plain\n---\n",
        );
        let install = home.join("plugins/docs");
        skill(
            &install.join("skills"),
            "docx",
            "---\nname: docx\ndescription: Word\n---\n",
        );
        let off = home.join("plugins/off");
        skill(&off.join("skills"), "nope", "---\nname: nope\n---\n");
        let other = home.join("plugins/other");
        skill(
            &other.join("skills"),
            "elsewhere",
            "---\nname: elsewhere\n---\n",
        );
        fs::create_dir_all(home.join(".claude/plugins")).expect("mkdir");
        fs::write(
            home.join(".claude/plugins/installed_plugins.json"),
            serde_json::json!({"version": 2, "plugins": {
                "docs@market": [{"scope": "user", "installPath": install}],
                "off@market": [{"scope": "user", "installPath": off}],
                "other@market": [{"scope": "project", "projectPath": ot_platform::abs!("/somewhere/else"), "installPath": other}],
            }})
            .to_string(),
        )
        .expect("write");
        fs::write(
            home.join(".claude/settings.json"),
            r#"{"enabledPlugins": {"off@market": false}}"#,
        )
        .expect("write");
        Fixture {
            _dir: dir,
            repo,
            home,
        }
    }

    #[test]
    fn discovers_repo_mac_and_plugin_skills_once_each() {
        let f = fixture();
        let found = discover(Some(&f.repo), Some(&f.home));
        let names: Vec<(&str, SkillSource)> =
            found.iter().map(|s| (s.name.as_str(), s.source)).collect();
        assert_eq!(
            names,
            [
                ("ot-loop", SkillSource::Repository),
                ("plain", SkillSource::Repository),
                ("Bad Name", SkillSource::Mac),
                ("plain", SkillSource::Mac),
                ("docs:docx", SkillSource::Plugin),
            ]
        );
        assert_eq!(
            found[0].description.as_deref(),
            Some("Drive a plan to a PR.")
        );
        // The symlink in `.claude/skills` was reached first only through `.claude`; one entry.
        assert!(found[0].path.ends_with(".claude/skills/loop"));
        assert!(!found[2].valid_name);
        assert_eq!(found[2].description.as_deref(), Some("quoted"));
        assert!(found[4].valid_name);
        assert_eq!(found[4].plugin.as_deref(), Some("docs"));
    }

    #[test]
    fn a_project_plugin_applies_to_its_project_only() {
        let f = fixture();
        let index = f.home.join(".claude/plugins/installed_plugins.json");
        let text = fs::read_to_string(&index).expect("read").replace(
            ot_platform::abs!("/somewhere/else"),
            &f.repo.to_string_lossy(),
        );
        fs::write(&index, text).expect("write");
        let found = discover(Some(&f.repo), Some(&f.home));
        assert!(found.iter().any(|s| s.name == "other:elsewhere"));
        assert!(!found.iter().any(|s| s.name.starts_with("off:")));
    }

    #[test]
    fn missing_folders_are_skipped() {
        assert!(
            discover(
                Some(Path::new("/nonexistent/x")),
                Some(Path::new("/nonexistent/y"))
            )
            .is_empty()
        );
        assert!(discover(None, None).is_empty());
    }

    #[test]
    fn reads_a_file_and_lists_the_folder() -> Result<(), ApiError> {
        let f = fixture();
        let folder = f.repo.join(".agents/skills/loop");
        fs::create_dir_all(folder.join("scripts")).expect("mkdir");
        fs::write(folder.join("scripts/check.sh"), "echo a\necho b\n").expect("write");
        fs::write(folder.join("blob.bin"), [0u8, 1, 2]).expect("write");
        fs::write(folder.join("big.txt"), vec![b'a'; 600 * 1024]).expect("write");
        let read = read_skill(&folder, "SKILL.md")?;
        let paths: Vec<&str> = read.files.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            ["SKILL.md", "big.txt", "blob.bin", "scripts/check.sh"]
        );
        assert_eq!(read.frontmatter[0].key, "name");
        assert!(matches!(&read.file.body, SkillFileBody::Text { text } if text.contains("# Loop")));
        assert_eq!(read.files[3].lines, Some(2));

        let script = read_skill(&folder, "scripts/check.sh")?;
        assert!(
            matches!(&script.file.body, SkillFileBody::Text { text } if text == "echo a\necho b\n")
        );
        assert_eq!(script.file.lines, Some(2));
        let blob = read_skill(&folder, "blob.bin")?;
        assert_eq!(blob.file.body, SkillFileBody::NotPreviewable);
        assert_eq!(blob.file.bytes, 3);
        let big = read_skill(&folder, "big.txt")?;
        assert_eq!(big.file.body, SkillFileBody::TooLarge);
        assert_eq!(big.file.bytes, 600 * 1024);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn refuses_parent_paths_and_symlinks_out_of_the_folder() {
        let f = fixture();
        let folder = f.repo.join(".agents/skills/loop");
        fs::write(f.repo.join("secret.txt"), "secret").expect("write");
        std::os::unix::fs::symlink(f.repo.join("secret.txt"), folder.join("link.txt"))
            .expect("symlink");
        for bad in [
            "../../../secret.txt",
            "/etc/passwd",
            "scripts/../../x",
            "link.txt",
            "",
        ] {
            assert!(
                matches!(
                    read_skill(&folder, bad),
                    Err(ApiError::Invalid(_) | ApiError::NotFound(_))
                ),
                "{bad}"
            );
        }
        assert!(matches!(
            read_skill(&folder, "link.txt"),
            Err(ApiError::Invalid(_))
        ));
        // The escaping link is not listed either.
        let read = read_skill(&folder, "SKILL.md").expect("read");
        assert!(read.files.iter().all(|e| e.path != "link.txt"));
    }

    #[test]
    fn frontmatter_handles_block_scalars_and_quotes() {
        let fields =
            frontmatter("---\nname: 'a'\nnote: |\n  l1\n  l2\n# Why x: a reason\nx: y\n---\nbody");
        let pairs: Vec<(&str, &str)> = fields
            .iter()
            .map(|f| (f.key.as_str(), f.value.as_str()))
            .collect();
        assert_eq!(pairs, [("name", "a"), ("note", "l1\nl2"), ("x", "y")]);
        assert!(frontmatter("no front").is_empty());
    }
}
