//! The files a pull request changes with their patches, one page at a time.
//!
//! ```text
//! forge         pages                              patches
//! GitHub        pulls/{n}/files, 3000 files at most  with each file
//! GitLab        merge_requests/{n}/diffs           with each file (`/changes` at once before 15.7)
//! Forgejo       pulls/{n}/files                    out of the one `.diff`, read for each page
//! Azure DevOps  the last iteration's changes       none
//! ```
//!
//! A page is of one version of the pull request (its head commit and the branch it merges into, or
//! Azure's iteration), which the cursor carries. The version is read before the first page and
//! after every later one: a page that may be of another version is dropped, and the first page of
//! the new version is answered in its place, so a list never mixes two.

use std::collections::HashMap;

use ot_store::domain::{ForgeKind, PullRequestFile, PullRequestFilesPage, PullRequestPart};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::cli::parse_json;
use super::pull_detail::{items, not_found, plain_reason, some, text_at, u32_at, with_list};
use super::pull_page::{header, not_a_position};
use super::{AzureTracker, ForgejoTracker, GhTracker, GlabTracker};
use crate::IssueError;

/// How many files a page holds: the most GitHub gives.
pub const PULL_REQUEST_FILES_PAGE_SIZE: usize = 100;
/// GitHub lists no more files of a pull request than this.
const GH_FILES_MAX: usize = 3000;
/// The most files Forgejo and Gitea give at once, as they come.
const TEA_FILES: usize = 50;

/// What a pull request is now.
struct Version {
    /// Differs whenever the files may.
    key: String,
    head: Option<String>,
    total: Option<u32>,
    /// The forge counts more files than it will say ("1000+").
    uncounted: bool,
    /// The pull request's page on the forge.
    url: String,
}

/// Where a page starts: written `page:served:version`.
struct At {
    /// Counting from 1.
    page: usize,
    /// How many files the pages before held.
    served: usize,
    /// [`Version::key`] of those pages.
    version: String,
}

impl At {
    fn parse(cursor: &str) -> Result<Self, IssueError> {
        let mut parts = cursor.splitn(3, ':');
        let mut number = || parts.next().and_then(|part| part.parse::<usize>().ok());
        match (number(), number(), parts.next()) {
            (Some(page), Some(served), Some(version))
                if (2..1_000_000).contains(&page) && served < 100_000_000 =>
            {
                Ok(Self {
                    page,
                    served,
                    version: version.to_owned(),
                })
            }
            _ => Err(not_a_position()),
        }
    }
}

/// A page as the forge gave it.
#[derive(Default)]
struct Raw {
    files: Vec<PullRequestFile>,
    /// Another page follows, as far as this one shows.
    more: bool,
    /// The forge may give fewer files at once than it was asked for, so whether more follow is
    /// told by its count when it gives one.
    by_count: bool,
    diff_missing: Option<String>,
    /// The forge said itself that it left files out.
    overflow: bool,
}

/// How one forge gives a pull request's files.
trait FilePages {
    const FORGE: ForgeKind;

    async fn files_version(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<Version, IssueError>;

    async fn files_at(
        &self,
        number: u64,
        at: &At,
        cancel: &CancellationToken,
    ) -> Result<Raw, IssueError>;
}

/// One page for `cursor`, or the first page again when the pull request moved since.
async fn page_of<T: FilePages>(
    forge: &T,
    number: u64,
    cursor: Option<&str>,
    cancel: &CancellationToken,
) -> Result<PullRequestFilesPage, IssueError> {
    let mut moved_to = None;
    if let Some(cursor) = cursor {
        let at = At::parse(cursor)?;
        let raw = forge.files_at(number, &at, cancel).await?;
        let now = forge.files_version(number, cancel).await?;
        if now.key == at.version {
            return Ok(assemble(T::FORGE, raw, &at, now, false));
        }
        moved_to = Some(now);
    }
    let restarted = moved_to.is_some();
    let now = match moved_to {
        Some(now) => now,
        None => forge.files_version(number, cancel).await?,
    };
    // A push right here puts the new files under the old version: the next page then starts again.
    let at = At {
        page: 1,
        served: 0,
        version: now.key.clone(),
    };
    let raw = forge.files_at(number, &at, cancel).await?;
    Ok(assemble(T::FORGE, raw, &at, now, restarted))
}

fn assemble(
    forge: ForgeKind,
    raw: Raw,
    at: &At,
    version: Version,
    restarted: bool,
) -> PullRequestFilesPage {
    let Raw {
        mut files,
        more,
        by_count,
        diff_missing,
        overflow,
    } = raw;
    let served = at.served + files.len();
    let short = version
        .total
        .filter(|total| usize::try_from(*total).is_ok_and(|total| served < total));
    let more = if by_count && version.total.is_some() {
        short.is_some() && !files.is_empty()
    } else {
        more
    };
    let name = forge.display_name();
    let incomplete = match short {
        _ if more => None,
        Some(total) => Some(format!(
            "{name} lists only {served} of the {total} files of this pull request"
        )),
        _ if overflow || version.uncounted => Some(format!(
            "{name} lists only {served} files of this pull request, which has more"
        )),
        _ => None,
    };
    for file in files.iter_mut().filter(|file| file.patch_omitted.is_some()) {
        file.url = some(files_url(forge, &version.url, &file.path));
    }
    PullRequestFilesPage {
        files,
        next: more.then(|| format!("{}:{served}:{}", at.page + 1, version.key)),
        total: version.total,
        head_sha: version.head,
        restarted,
        diff_missing,
        incomplete,
    }
}

/// Where the forge shows the changes of the pull request at `url`, at `path` where it can.
fn files_url(forge: ForgeKind, url: &str, path: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    match forge {
        ForgeKind::GitHub => {
            use sha2::{Digest, Sha256};
            let anchor: String = Sha256::digest(path.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            format!("{url}/files#diff-{anchor}")
        }
        ForgeKind::GitLab => format!("{url}/diffs"),
        ForgeKind::Forgejo => format!("{url}/files"),
        ForgeKind::AzureDevOps => format!("{url}?_a=files"),
        ForgeKind::Bitbucket => url.to_owned(),
    }
}

/// Why `forge` gave no patch for a file it counts `lines` changed lines in.
fn omitted(forge: ForgeKind, lines: u32) -> String {
    let name = forge.display_name();
    if lines > 0 {
        format!("{name} leaves out this file's diff because it is too large")
    } else {
        format!("{name} gives no diff for this file: it is binary or empty")
    }
}

/// A later page, or a page's part, that failed: in plain words, with the CLI's own in the log.
fn failure(forge: ForgeKind, number: u64, err: IssueError) -> IssueError {
    match super::pulls::how_to_fix(forge, err) {
        IssueError::Failed(why) if why != not_found_text(number) => {
            tracing::warn!(
                forge = forge.display_name(),
                number,
                why,
                "could not read the files of a pull request"
            );
            IssueError::Failed(plain_reason(
                forge,
                PullRequestPart::Files,
                &IssueError::Failed(why),
            ))
        }
        other => other,
    }
}

fn not_found_text(number: u64) -> String {
    not_found(number).to_string()
}

/// A pull request the forge says it does not have.
fn or_not_found<T>(number: u64, read: Result<T, IssueError>) -> Result<T, IssueError> {
    match read {
        Err(IssueError::NotFound(_)) => Err(not_found(number)),
        other => other,
    }
}

// --- a diff of many files ---

/// A unified diff of many files split into one patch per file.
#[derive(Debug, PartialEq, Eq)]
struct FilePatch {
    path: String,
    old_path: Option<String>,
    patch: String,
    additions: u32,
    deletions: u32,
}

/// Count the added and removed lines of a patch.
fn count_lines(patch: &str) -> (u32, u32) {
    let (mut add, mut del) = (0, 0);
    for line in patch.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            add += 1;
        } else if line.starts_with('-') {
            del += 1;
        }
    }
    (add, del)
}

/// Whether git wrote that the file is binary in the place of its hunks.
fn says_binary(patch: &str) -> bool {
    !patch.lines().any(|line| line.starts_with("@@"))
        && patch
            .lines()
            .any(|line| line.starts_with("Binary files ") || line == "GIT binary patch")
}

/// Split `git diff` output at its `diff --git` lines.
fn split_unified_diff(diff: &str) -> Vec<FilePatch> {
    let mut out: Vec<FilePatch> = Vec::new();
    let mut current: Option<(String, Option<String>, Vec<&str>)> = None;
    let mut finish = |current: &mut Option<(String, Option<String>, Vec<&str>)>| {
        if let Some((path, old_path, lines)) = current.take() {
            let patch = lines.join("\n");
            let (additions, deletions) = count_lines(&patch);
            out.push(FilePatch {
                path,
                old_path,
                patch,
                additions,
                deletions,
            });
        }
    };
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            finish(&mut current);
            let (old, new) = rest
                .split_once(" b/")
                .map_or((rest, rest), |(old, new)| (old, new));
            let old = old.strip_prefix("a/").unwrap_or(old).to_owned();
            let new = new.to_owned();
            let old_path = (old != new).then_some(old);
            current = Some((new, old_path, vec![line]));
        } else if let Some((_, _, lines)) = current.as_mut() {
            lines.push(line);
        }
    }
    finish(&mut current);
    out
}

/// `files` with the patch of the same path each, and why a changed one has none.
fn attach_patches(forge: ForgeKind, files: &mut [PullRequestFile], patches: Vec<FilePatch>) {
    let mut by_path: HashMap<String, FilePatch> = patches
        .into_iter()
        .map(|patch| (patch.path.clone(), patch))
        .collect();
    for file in files {
        if let Some(found) = by_path.remove(&file.path) {
            file.additions.get_or_insert(found.additions);
            file.deletions.get_or_insert(found.deletions);
            if says_binary(&found.patch) {
                file.patch_omitted = Some(omitted(forge, 0));
            }
            file.patch = some(found.patch);
        } else {
            let lines = changed_lines(file);
            if lines > 0 || file.old_path.is_none() {
                file.patch_omitted = Some(omitted(forge, lines));
            }
        }
    }
}

fn changed_lines(file: &PullRequestFile) -> u32 {
    file.additions.unwrap_or(0) + file.deletions.unwrap_or(0)
}

// --- GitHub ---

fn gh_file(raw: &Value) -> Option<PullRequestFile> {
    let mut file = PullRequestFile {
        path: text_at(raw, "/filename")?,
        old_path: text_at(raw, "/previous_filename"),
        additions: u32_at(raw, "/additions"),
        deletions: u32_at(raw, "/deletions"),
        patch: text_at(raw, "/patch"),
        ..PullRequestFile::default()
    };
    let lines = changed_lines(&file);
    // A file only moved, or only given another mode, has nothing to show.
    let still = matches!(
        text_at(raw, "/status").as_deref(),
        Some("renamed" | "copied" | "changed" | "unchanged")
    );
    if file.patch.is_none() && (lines > 0 || !still) {
        file.patch_omitted = Some(omitted(ForgeKind::GitHub, lines));
    }
    Some(file)
}

impl FilePages for GhTracker {
    const FORGE: ForgeKind = ForgeKind::GitHub;

    async fn files_version(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<Version, IssueError> {
        let out = self
            .rest("GET", &format!("pulls/{number}"), None, cancel)
            .await;
        let raw: Value = parse_json("gh", &or_not_found(number, out)?)?;
        let head = text_at(&raw, "/head/sha");
        Ok(Version {
            key: version_key(head.as_deref(), text_at(&raw, "/base/ref")),
            head,
            total: u32_at(&raw, "/changed_files"),
            uncounted: false,
            url: text_at(&raw, "/html_url").unwrap_or_default(),
        })
    }

    async fn files_at(
        &self,
        number: u64,
        at: &At,
        cancel: &CancellationToken,
    ) -> Result<Raw, IssueError> {
        let size = PULL_REQUEST_FILES_PAGE_SIZE;
        let tail = format!("pulls/{number}/files?per_page={size}&page={}", at.page);
        let out = self.rest("GET", &tail, None, cancel).await;
        let listed = with_list("gh", parse_json("gh", &or_not_found(number, out)?)?, "")?;
        let listed = items(&listed, "");
        Ok(Raw {
            files: listed.iter().filter_map(gh_file).collect(),
            more: listed.len() >= size && at.page * size < GH_FILES_MAX,
            ..Raw::default()
        })
    }
}

/// The version of a pull request of `head` into `base`. Neither may hold a `:`.
fn version_key(head: Option<&str>, base: Option<String>) -> String {
    format!("{}:{}", head.unwrap_or_default(), base.unwrap_or_default())
}

// --- GitLab ---

fn gl_file(raw: &Value) -> Option<PullRequestFile> {
    let path = text_at(raw, "/new_path")?;
    let old_path = text_at(raw, "/old_path").filter(|old| *old != path);
    let patch = text_at(raw, "/diff");
    let counts = patch.as_deref().map(count_lines);
    let is = |key: &str| raw.get(key).and_then(Value::as_bool) == Some(true);
    let patch_omitted = if patch.is_none() && (is("too_large") || is("collapsed")) {
        Some(omitted(ForgeKind::GitLab, 1))
    } else if patch.as_deref().is_some_and(says_binary) {
        Some(omitted(ForgeKind::GitLab, 0))
    } else {
        None
    };
    Some(PullRequestFile {
        path,
        old_path,
        additions: counts.map(|c| c.0),
        deletions: counts.map(|c| c.1),
        patch,
        patch_omitted,
        url: None,
    })
}

/// A merge request's `changes_count`, a string that ends in `+` past the limit of its diffs.
pub(super) fn gl_changes_count(raw: &Value) -> (Option<u32>, bool) {
    let text = text_at(raw, "/changes_count").unwrap_or_default();
    (text.parse().ok(), text.ends_with('+'))
}

impl FilePages for GlabTracker {
    const FORGE: ForgeKind = ForgeKind::GitLab;

    async fn files_version(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<Version, IssueError> {
        let endpoint = format!("projects/:fullpath/merge_requests/{number}");
        let out = or_not_found(number, self.get_json(&endpoint, cancel).await)?;
        let raw: Value = parse_json("glab", &out)?;
        // The diffs are made after a push, and `diff_refs` is what they are of.
        let head = text_at(&raw, "/diff_refs/head_sha").or_else(|| text_at(&raw, "/sha"));
        let (total, uncounted) = gl_changes_count(&raw);
        Ok(Version {
            key: version_key(head.as_deref(), text_at(&raw, "/target_branch")),
            head,
            total,
            uncounted,
            url: text_at(&raw, "/web_url").unwrap_or_default(),
        })
    }

    async fn files_at(
        &self,
        number: u64,
        at: &At,
        cancel: &CancellationToken,
    ) -> Result<Raw, IssueError> {
        let base = format!("projects/:fullpath/merge_requests/{number}");
        let size = PULL_REQUEST_FILES_PAGE_SIZE;
        let endpoint = format!("{base}/diffs?page={}&per_page={size}", at.page);
        let (headers, body) = match self.get_with_headers(&endpoint, cancel).await {
            // GitLab before 15.7 has no such list: one answer holds what it gives.
            Err(IssueError::NotFound(_)) => return self.all_changes(&base, cancel).await,
            other => other?,
        };
        let listed = with_list("glab", parse_json("glab", &body)?, "")?;
        let listed = items(&listed, "");
        Ok(Raw {
            files: listed.iter().filter_map(gl_file).collect(),
            more: match header(&headers, "x-next-page") {
                Some(next) => !next.is_empty(),
                None => listed.len() >= size,
            },
            ..Raw::default()
        })
    }
}

impl GlabTracker {
    async fn all_changes(&self, base: &str, cancel: &CancellationToken) -> Result<Raw, IssueError> {
        let out = self.get_json(&format!("{base}/changes"), cancel).await?;
        let all = with_list("glab", parse_json("glab", &out)?, "/changes")?;
        Ok(Raw {
            files: items(&all, "/changes").iter().filter_map(gl_file).collect(),
            overflow: all.get("overflow").and_then(Value::as_bool) == Some(true),
            ..Raw::default()
        })
    }
}

// --- Forgejo and Gitea ---

fn tea_file(raw: &Value) -> Option<PullRequestFile> {
    Some(PullRequestFile {
        path: text_at(raw, "/filename")?,
        old_path: text_at(raw, "/previous_filename"),
        additions: u32_at(raw, "/additions"),
        deletions: u32_at(raw, "/deletions"),
        ..PullRequestFile::default()
    })
}

impl ForgejoTracker {
    /// The whole diff: Forgejo has no patches by the page.
    async fn whole_diff(
        &self,
        login: &str,
        base: &str,
        cancel: &CancellationToken,
    ) -> Result<String, IssueError> {
        let endpoint = format!("{base}.diff");
        let diff = self
            .tea(&["api", "--login", login, &endpoint], None, cancel)
            .await?;
        if diff.trim().is_empty() || diff.contains("diff --git ") {
            return Ok(diff);
        }
        let start: String = diff.chars().take(300).collect();
        Err(IssueError::Failed(format!("tea api printed: {start}")))
    }
}

impl FilePages for ForgejoTracker {
    const FORGE: ForgeKind = ForgeKind::Forgejo;

    async fn files_version(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<Version, IssueError> {
        let login = self.login(cancel).await?;
        let endpoint = format!("{}/pulls/{number}", self.repo_path());
        let raw = or_not_found(number, self.read_json(&login, &endpoint, cancel).await)?;
        // `tea api` may print the server's error as its answer.
        if raw.get("number").and_then(Value::as_u64).is_none() {
            let why = text_at(&raw, "/message").unwrap_or_else(|| "no pull request".to_owned());
            return Err(IssueError::Failed(format!("tea api printed: {why}")));
        }
        let head = text_at(&raw, "/head/sha");
        Ok(Version {
            key: version_key(head.as_deref(), text_at(&raw, "/base/ref")),
            head,
            total: u32_at(&raw, "/changed_files"),
            uncounted: false,
            url: text_at(&raw, "/html_url").unwrap_or_default(),
        })
    }

    async fn files_at(
        &self,
        number: u64,
        at: &At,
        cancel: &CancellationToken,
    ) -> Result<Raw, IssueError> {
        let login = self.login(cancel).await?;
        let base = format!("{}/pulls/{number}", self.repo_path());
        let endpoint = format!("{base}/files?page={}&limit={TEA_FILES}", at.page);
        let listed = self.get_list(&login, &endpoint, cancel).await;
        let diff = self.whole_diff(&login, &base, cancel).await;
        if matches!(listed, Err(IssueError::Cancelled))
            || matches!(diff, Err(IssueError::Cancelled))
        {
            return Err(IssueError::Cancelled);
        }
        let listed = match (listed, &diff) {
            (Ok(listed), _) => listed,
            // The list failed and the diff did not: it names every file.
            (Err(_), Ok(diff)) if at.page == 1 && !diff.trim().is_empty() => {
                let patches = split_unified_diff(diff);
                let mut files: Vec<PullRequestFile> = patches
                    .iter()
                    .map(|patch| PullRequestFile {
                        path: patch.path.clone(),
                        old_path: patch.old_path.clone(),
                        ..PullRequestFile::default()
                    })
                    .collect();
                attach_patches(Self::FORGE, &mut files, patches);
                return Ok(Raw {
                    files,
                    ..Raw::default()
                });
            }
            (Err(err), _) => return Err(err),
        };
        let listed = items(&listed, "");
        let mut files: Vec<PullRequestFile> = listed.iter().filter_map(tea_file).collect();
        let diff_missing = match diff {
            Ok(diff) => {
                attach_patches(Self::FORGE, &mut files, split_unified_diff(&diff));
                None
            }
            Err(err) => {
                tracing::warn!(number, %err, "could not read the diff of a pull request");
                Some(plain_reason(Self::FORGE, PullRequestPart::Diff, &err))
            }
        };
        Ok(Raw {
            more: listed.len() >= TEA_FILES,
            by_count: true,
            files,
            diff_missing,
            ..Raw::default()
        })
    }
}

// --- Azure DevOps ---

fn az_file(raw: &Value) -> Option<PullRequestFile> {
    let at_root = |path: String| path.trim_start_matches('/').to_owned();
    Some(PullRequestFile {
        path: text_at(raw, "/item/path").map(at_root)?,
        old_path: text_at(raw, "/originalPath").map(at_root),
        // No line counts either.
        patch_omitted: Some(
            "Azure DevOps gives no diffs here: this file's changes can be read there".to_owned(),
        ),
        ..PullRequestFile::default()
    })
}

impl FilePages for AzureTracker {
    const FORGE: ForgeKind = ForgeKind::AzureDevOps;

    /// The last iteration (push). One never changes, so a page of it is of one version.
    async fn files_version(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<Version, IssueError> {
        let pull = [format!("pullRequestId={number}")];
        let found = self
            .invoke_list("pullRequestIterations", &pull, &[], "/value", cancel)
            .await;
        let found = or_not_found(number, found)?;
        let id = |iteration: &Value| iteration.get("id").and_then(Value::as_u64);
        let last = items(&found, "/value").iter().max_by_key(|it| id(it));
        Ok(Version {
            key: last
                .and_then(id)
                .map(|id| id.to_string())
                .unwrap_or_default(),
            head: last.and_then(|last| text_at(last, "/sourceRefCommit/commitId")),
            total: None,
            uncounted: false,
            url: format!("{}/pullrequest/{number}", self.web_url),
        })
    }

    async fn files_at(
        &self,
        number: u64,
        at: &At,
        cancel: &CancellationToken,
    ) -> Result<Raw, IssueError> {
        if at.version.is_empty() {
            return Ok(Raw::default());
        }
        let size = PULL_REQUEST_FILES_PAGE_SIZE;
        let route = [
            format!("pullRequestId={number}"),
            format!("iterationId={}", at.version),
        ];
        let query = [
            format!("$top={size}"),
            format!("$skip={}", (at.page - 1) * size),
        ];
        let found = self
            .invoke_list(
                "pullRequestIterationChanges",
                &route,
                &query,
                "/changeEntries",
                cancel,
            )
            .await?;
        let listed = items(&found, "/changeEntries");
        Ok(Raw {
            files: listed.iter().filter_map(az_file).collect(),
            // Zero when nothing follows.
            more: match found.get("nextSkip").and_then(Value::as_u64) {
                Some(next) => next > 0,
                None => listed.len() >= size,
            },
            ..Raw::default()
        })
    }
}

macro_rules! read_files {
    ($tracker:ty) => {
        impl $tracker {
            /// One page of the files of pull request `number`.
            pub(super) async fn files_page(
                &self,
                number: u64,
                cursor: Option<&str>,
                cancel: &CancellationToken,
            ) -> Result<PullRequestFilesPage, IssueError> {
                page_of(self, number, cursor, cancel)
                    .await
                    .map_err(|err| failure(<Self as FilePages>::FORGE, number, err))
            }
        }
    };
}

read_files!(GhTracker);
read_files!(GlabTracker);
read_files!(ForgejoTracker);
read_files!(AzureTracker);

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::cli::stub::Bin;
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const GH_DIFF: &str = include_str!("pull_fixtures/github_detail.diff");
    const GL: &str = include_str!("pull_fixtures/gitlab_detail.json");
    const TEA: &str = include_str!("pull_fixtures/forgejo_detail.json");
    const TEA_DIFF: &str = include_str!("pull_fixtures/forgejo_detail.diff");
    const AZ: &str = include_str!("pull_fixtures/azure_detail.json");
    /// A CLI that fails as one does when its server has a problem.
    const DOWN: &str = "echo 'HTTP 502: Bad Gateway (https://api.example/pulls/1)' >&2; exit 1";

    /// A shell `cat` of `text`, for a stub's answer.
    fn say(text: &str) -> String {
        format!("cat <<'RECORDED'\n{}\nRECORDED\n", text.trim_end())
    }

    fn cases(on: &str, answers: &[(&str, String)]) -> String {
        let mut script = format!("case \"{on}\" in\n");
        for (pattern, answer) in answers {
            script.push_str(&format!("{pattern}) {answer}\n;;\n"));
        }
        script.push_str("*) echo \"no case: $*\" >&2; exit 1;;\nesac");
        script
    }

    fn paths(page: &PullRequestFilesPage) -> Vec<&str> {
        page.files.iter().map(|file| file.path.as_str()).collect()
    }

    fn why<T: std::fmt::Debug>(read: Result<T, IssueError>) -> String {
        read.err().map(|err| err.to_string()).unwrap_or_default()
    }

    #[test]
    fn a_diff_splits_into_one_patch_per_file() {
        let patches = split_unified_diff(GH_DIFF);
        assert_eq!(
            patches.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(),
            ["README.md", "src/lib.rs"]
        );
        assert_eq!((patches[1].additions, patches[1].deletions), (2, 1));
        assert!(patches[1].patch.starts_with("diff --git a/src/lib.rs"));
        assert!(patches[1].patch.contains("+newer"));
        assert!(!patches[0].patch.contains("newer"));
    }

    #[test]
    fn a_cursor_that_is_none_is_refused() {
        for cursor in ["", "2", "1:0:a", "x:100:a", "2:100", "99999999:1:a"] {
            assert!(At::parse(cursor).is_err(), "{cursor}");
        }
        let at = At::parse("2:100:abc:feature/x:y").expect("a cursor");
        assert_eq!((at.page, at.served), (2, 100));
        assert_eq!(at.version, "abc:feature/x:y");
    }

    // --- GitHub ---

    fn gh_files(from: usize, count: usize) -> String {
        let files: Vec<Value> = (from..from + count)
            .map(|n| {
                json!({
                    "filename": format!("src/f{n}.rs"), "status": "modified",
                    "additions": 1, "deletions": 0, "patch": "@@ -1 +1,2 @@\n a\n+b",
                })
            })
            .collect();
        say(&Value::Array(files).to_string())
    }

    fn gh_pull(head: &str, count: usize) -> String {
        say(&json!({
            "number": 7, "changed_files": count, "head": { "sha": head },
            "base": { "ref": "main" }, "html_url": "https://github.com/o/r/pull/7",
        })
        .to_string())
    }

    /// The tracker, whose `gh api` answers by the end of the address.
    fn github(bin: &Bin, answers: &[(&str, String)]) -> std::io::Result<GhTracker> {
        let mut tracker = GhTracker::new(bin.path().to_path_buf(), None).with_repo("o/r");
        tracker.gh = bin.stub("gh", &cases("$*", answers))?.into_os_string();
        Ok(tracker)
    }

    #[tokio::test]
    async fn github_gives_every_file_by_the_page() -> TestResult {
        let bin = Bin::new()?;
        let tracker = github(
            &bin,
            &[
                ("*'&page=1'*", gh_files(0, 100)),
                ("*'&page=2'*", gh_files(100, 100)),
                ("*'&page=3'*", gh_files(200, 37)),
                ("*pulls/7*", gh_pull("aaa", 237)),
            ],
        )?;
        let cancel = CancellationToken::new();
        let mut cursor: Option<String> = None;
        let mut all = Vec::new();
        for (size, more) in [(100, true), (100, true), (37, false)] {
            let page = tracker.files_page(7, cursor.as_deref(), &cancel).await?;
            assert_eq!((page.files.len(), page.next.is_some()), (size, more));
            assert_eq!(page.total, Some(237));
            assert_eq!(page.head_sha.as_deref(), Some("aaa"));
            assert!(!page.restarted && page.incomplete.is_none());
            all.extend(page.files.into_iter().map(|file| file.path));
            cursor = page.next;
        }
        all.dedup();
        assert_eq!(all.len(), 237);
        Ok(())
    }

    #[tokio::test]
    async fn github_says_why_a_file_has_no_patch() -> TestResult {
        let bin = Bin::new()?;
        let files = json!([
            { "filename": "big.json", "status": "modified", "additions": 90000, "deletions": 2 },
            { "filename": "logo.png", "status": "added", "additions": 0, "deletions": 0 },
            { "filename": "new.rs", "previous_filename": "old.rs", "status": "renamed",
              "additions": 0, "deletions": 0 },
        ]);
        let tracker = github(
            &bin,
            &[
                ("*'&page=1'*", say(&files.to_string())),
                ("*pulls/7*", gh_pull("aaa", 3)),
            ],
        )?;
        let page = tracker
            .files_page(7, None, &CancellationToken::new())
            .await?;
        let [big, logo, moved] = &page.files[..] else {
            return Err("three files".into());
        };
        assert_eq!(
            big.patch_omitted.as_deref(),
            Some("GitHub leaves out this file's diff because it is too large")
        );
        assert!(
            big.url
                .as_deref()
                .is_some_and(|url| url.starts_with("https://github.com/o/r/pull/7/files#diff-"))
        );
        assert!(
            logo.patch_omitted
                .as_deref()
                .is_some_and(|why| why.contains("binary"))
        );
        // Moved as it was: nothing is left out.
        assert_eq!((&moved.patch_omitted, &moved.url), (&None, &None));
        assert_eq!(moved.old_path.as_deref(), Some("old.rs"));
        Ok(())
    }

    #[tokio::test]
    async fn github_failing_a_page_is_an_error_in_plain_words() -> TestResult {
        let bin = Bin::new()?;
        let tracker = github(
            &bin,
            &[
                ("*'&page=1'*", gh_files(0, 100)),
                ("*'&page=2'*", DOWN.to_owned()),
                ("*pulls/7*", gh_pull("aaa", 237)),
            ],
        )?;
        let cancel = CancellationToken::new();
        let first = tracker.files_page(7, None, &cancel).await?;
        let why = why(tracker.files_page(7, first.next.as_deref(), &cancel).await);
        assert!(why.starts_with("GitHub had a problem of its own"), "{why}");
        Ok(())
    }

    #[tokio::test]
    async fn a_push_between_two_pages_answers_the_new_first_page() -> TestResult {
        let bin = Bin::new()?;
        let tracker = github(
            &bin,
            &[
                ("*'&page=1'*", gh_files(0, 100)),
                ("*'&page=2'*", gh_files(100, 50)),
                ("*pulls/7*", gh_pull("bbb", 150)),
            ],
        )?;
        let cancel = CancellationToken::new();
        // The branch it merges into changes the files as well as its own head does.
        for old in ["2:100:aaa:main", "2:100:bbb:release"] {
            let page = tracker.files_page(7, Some(old), &cancel).await?;
            assert!(page.restarted, "{old}");
            assert_eq!(page.files[0].path, "src/f0.rs");
            assert_eq!(page.head_sha.as_deref(), Some("bbb"));
            let next = page.next.ok_or("a second page")?;
            let second = tracker.files_page(7, Some(&next), &cancel).await?;
            assert_eq!((second.restarted, second.files.len()), (false, 50));
        }
        Ok(())
    }

    #[tokio::test]
    async fn github_stops_at_the_most_it_lists_and_says_so() -> TestResult {
        let bin = Bin::new()?;
        let tracker = github(
            &bin,
            &[
                ("*'&page=30'*", gh_files(2900, 100)),
                ("*pulls/7*", gh_pull("aaa", 4100)),
            ],
        )?;
        let page = tracker
            .files_page(7, Some("30:2900:aaa:main"), &CancellationToken::new())
            .await?;
        assert_eq!(page.next, None);
        assert_eq!(
            page.incomplete.as_deref(),
            Some("GitHub lists only 3000 of the 4100 files of this pull request")
        );
        Ok(())
    }

    // --- GitLab ---

    fn gitlab(bin: &Bin, answers: &[(&str, String)]) -> std::io::Result<GlabTracker> {
        let mut tracker =
            GlabTracker::new(bin.path().to_path_buf(), None).with_project("gitlab-org/cli");
        tracker.glab = bin.stub("glab", &cases("$*", answers))?.into_os_string();
        Ok(tracker)
    }

    /// An answer as `glab api --include` prints it.
    fn with_next(next: &str, files: &Value) -> String {
        say(&format!(
            "HTTP/2.0 200 OK\nContent-Type: application/json\nX-Next-Page: {next}\n\n{files}"
        ))
    }

    fn gl_mr(count: &str) -> Result<String, Box<dyn std::error::Error>> {
        let whole: Value = serde_json::from_str(GL)?;
        let mut mr = whole["mr"].clone();
        mr["changes_count"] = json!(count);
        Ok(say(&mr.to_string()))
    }

    #[tokio::test]
    async fn gitlab_follows_its_own_next_page() -> TestResult {
        let bin = Bin::new()?;
        let one = json!([
            { "old_path": "go.mod", "new_path": "go.mod", "diff": "@@ -5,3 +5,3 @@\n-old\n+new\n" },
            { "old_path": "a.txt", "new_path": "b.txt", "renamed_file": true, "diff": "" },
        ]);
        let two = json!([
            { "old_path": "big.json", "new_path": "big.json", "diff": "", "too_large": true },
            { "old_path": "l.png", "new_path": "l.png",
              "diff": "Binary files a/l.png and b/l.png differ\n" },
        ]);
        let tracker = gitlab(
            &bin,
            &[
                ("*'/diffs?page=1&'*", with_next("2", &one)),
                ("*'/diffs?page=2&'*", with_next("", &two)),
                ("*/merge_requests/4817*", gl_mr("4")?),
            ],
        )?;
        let cancel = CancellationToken::new();
        let first = tracker.files_page(4817, None, &cancel).await?;
        assert_eq!(paths(&first), ["go.mod", "b.txt"]);
        assert_eq!((first.files[0].additions, first.total), (Some(1), Some(4)));
        assert_eq!(first.files[1].old_path.as_deref(), Some("a.txt"));
        assert_eq!(first.files[1].patch_omitted, None);
        assert_eq!(first.head_sha.as_deref(), Some("ccc333"));
        let second = tracker
            .files_page(4817, first.next.as_deref(), &cancel)
            .await?;
        assert_eq!(second.next, None);
        assert!(second.files.iter().all(|file| {
            file.patch_omitted.is_some()
                && file
                    .url
                    .as_deref()
                    .is_some_and(|url| url.ends_with("/diffs"))
        }));
        Ok(())
    }

    #[tokio::test]
    async fn an_old_gitlab_answers_at_once_and_says_when_short() -> TestResult {
        let bin = Bin::new()?;
        let whole: Value = serde_json::from_str(GL)?;
        let mut changes = whole["changes"].clone();
        changes["overflow"] = json!(true);
        let tracker = gitlab(
            &bin,
            &[
                (
                    "*/diffs*",
                    "echo 'glab: 404 Not Found (HTTP 404)' >&2; exit 1".to_owned(),
                ),
                ("*/changes*", say(&changes.to_string())),
                ("*/merge_requests/4817*", gl_mr("1000+")?),
            ],
        )?;
        let page = tracker
            .files_page(4817, None, &CancellationToken::new())
            .await?;
        assert_eq!(paths(&page), ["go.mod", "b.txt"]);
        assert_eq!((page.next, page.total), (None, None));
        assert_eq!(
            page.incomplete.as_deref(),
            Some("GitLab lists only 2 files of this pull request, which has more")
        );
        Ok(())
    }

    // --- Forgejo ---

    fn forgejo(
        bin: &Bin,
        answers: &[(&str, String)],
    ) -> Result<ForgejoTracker, Box<dyn std::error::Error>> {
        let whole: Value = serde_json::from_str(TEA)?;
        let mut pull = whole["pull"].clone();
        pull["changed_files"] = json!(3);
        let mut all = answers.to_vec();
        all.push(("*/pulls/15737", say(&pull.to_string())));
        let script = format!(
            "if [ \"$1\" = login ]; then echo '[{{\"name\":\"main\",\"url\":\"https://codeberg.org\"}}]'; exit 0; fi\n{}",
            cases("$4", &all)
        );
        let mut tracker = ForgejoTracker::for_remote(
            bin.path().to_path_buf(),
            "https://codeberg.org/forgejo/forgejo",
        )
        .ok_or("a remote")?;
        tracker.path = None;
        tracker.tea = bin.stub("tea", &script)?.into_os_string();
        Ok(tracker)
    }

    fn tea_files() -> Result<String, Box<dyn std::error::Error>> {
        let whole: Value = serde_json::from_str(TEA)?;
        Ok(say(&whole["files"].to_string()))
    }

    #[tokio::test]
    async fn forgejo_takes_each_pages_patches_out_of_the_diff() -> TestResult {
        let bin = Bin::new()?;
        let last = json!([{ "filename": "logo.png", "additions": 0, "deletions": 0 }]);
        let tracker = forgejo(
            &bin,
            &[
                // A server that gives fewer at once than asked: its count says more follow.
                ("*'/files?page=1&'*", tea_files()?),
                ("*'/files?page=2&'*", say(&last.to_string())),
                ("*.diff", say(TEA_DIFF)),
            ],
        )?;
        let cancel = CancellationToken::new();
        let first = tracker.files_page(15737, None, &cancel).await?;
        assert_eq!(paths(&first), ["ci.yml", "new/name.yml"]);
        assert!(
            first.files[0]
                .patch
                .as_deref()
                .is_some_and(|patch| patch.contains("10.6"))
        );
        assert_eq!(first.files[1].old_path.as_deref(), Some("old/name.yml"));
        assert_eq!(first.files[1].patch_omitted, None);
        let second = tracker
            .files_page(15737, first.next.as_deref(), &cancel)
            .await?;
        assert_eq!((paths(&second), &second.next), (vec!["logo.png"], &None));
        assert!(second.files[0].patch_omitted.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn forgejo_keeps_the_files_without_the_diff_and_the_diff_without_the_list() -> TestResult
    {
        // `tea api` may print the server's error as its answer.
        for failure in [DOWN, "echo '{\"message\":\"error\"}'"] {
            let bin = Bin::new()?;
            let answers = [("*/files?*", tea_files()?), ("*.diff", failure.to_owned())];
            let page = forgejo(&bin, &answers)?
                .files_page(15737, None, &CancellationToken::new())
                .await?;
            assert_eq!(page.files.len(), 2);
            assert!(page.diff_missing.is_some());
            // Not read is not the same as not given.
            assert!(page.files.iter().all(|file| file.patch_omitted.is_none()));

            let bin = Bin::new()?;
            let answers = [("*/files?*", failure.to_owned()), ("*.diff", say(TEA_DIFF))];
            let page = forgejo(&bin, &answers)?
                .files_page(15737, None, &CancellationToken::new())
                .await?;
            assert_eq!((paths(&page), &page.next), (vec!["ci.yml"], &None));
            assert!(page.files[0].patch.is_some());
        }
        Ok(())
    }

    // --- Azure DevOps ---

    #[tokio::test]
    async fn azure_pages_the_last_iteration() -> TestResult {
        let whole: Value = serde_json::from_str(AZ)?;
        let bin = Bin::new()?;
        let mut more = whole["changes"].clone();
        more["nextSkip"] = json!(100);
        let last = json!({ "changeEntries": [{ "item": { "path": "/z.rs" } }], "nextSkip": 0 });
        let answers = [
            (
                "*pullRequestIterations*",
                say(&whole["iterations"].to_string()),
            ),
            ("*'$skip=0'*", say(&more.to_string())),
            ("*'$skip=100'*", say(&last.to_string())),
        ];
        let mut tracker = AzureTracker::for_remote(
            bin.path().to_path_buf(),
            "https://dev.azure.com/acme/proj/_git/app",
        )
        .ok_or("a remote")?;
        tracker.az = bin.stub("az", &cases("$*", &answers))?.into_os_string();
        let cancel = CancellationToken::new();
        let first = tracker.files_page(22, None, &cancel).await?;
        assert_eq!(paths(&first), ["src/main.rs", "src/new.rs"]);
        assert_eq!(first.files[1].old_path.as_deref(), Some("src/old.rs"));
        // `az` has no patches or line counts: None, not a guess, and it is said.
        let file = &first.files[0];
        assert_eq!((&file.patch, file.additions), (&None, None));
        assert!(file.patch_omitted.is_some() && file.url.is_some());
        let second = tracker
            .files_page(22, first.next.as_deref(), &cancel)
            .await?;
        assert_eq!((paths(&second), &second.next), (vec!["z.rs"], &None));
        // The iteration asked for is the last.
        assert!(
            bin.calls("az")
                .iter()
                .any(|call| call.contains(&"iterationId=2".to_owned()))
        );
        Ok(())
    }
}
