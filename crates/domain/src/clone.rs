//! Cloning a repository (`repository.clone`): turning what a person pastes into a clone URL, the
//! `owner/name` a default destination is named after, the HTTPS twin of an SSH URL, and the
//! types a clone job reports. Pure text and data, no I/O.

use serde::{Deserialize, Serialize};

use crate::{AddedFolder, JobId, normalize_remote_url};

/// The clone URL for what a person pasted. A web page URL of a forge (GitHub `/tree/..`,
/// `/blob/..`, `/pull/..`; GitLab `/-/..`; Azure DevOps `/_git/<repo>/..` and its query; Bitbucket
/// `/src/..`; Forgejo `/src/branch/..`) becomes the repository's own URL. Every other text
/// (`git@host:o/r.git`, `ssh://..`, `https://host/o/r.git`, `file://..`, a path) comes back
/// trimmed and otherwise exactly as given.
#[must_use]
pub fn normalize_clone_url(input: &str) -> String {
    let text = input.trim();
    let Some((scheme, rest)) = text.split_once("://") else {
        return text.to_owned();
    };
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return text.to_owned();
    }
    let Some((authority, path)) = rest.split_once('/') else {
        return text.to_owned();
    };
    // Only the part before a query or fragment is a path.
    let (path, query) = path
        .find(['?', '#'])
        .map_or((path, ""), |at| (&path[..at], &path[at..]));
    let segments: Vec<&str> = path.split('/').collect();
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .to_ascii_lowercase();
    let keep = web_page_repository_len(&host, &segments);
    match keep {
        Some(len) if len < segments.len() || !query.is_empty() => {
            format!("{scheme}://{authority}/{}", segments[..len].join("/"))
        }
        _ => text.to_owned(),
    }
}

/// How many leading path segments name the repository when `segments` is a forge's web page
/// for it, `None` when the path is not recognised as one.
fn web_page_repository_len(host: &str, segments: &[&str]) -> Option<usize> {
    // GitLab: everything after `/-/` is a page of the project (the project path may be nested).
    if let Some(at) = segments.iter().position(|segment| *segment == "-")
        && at >= 2
    {
        return Some(at);
    }
    // Azure DevOps: `<org>/<project>/_git/<repo>/..`, or `_git/<repo>` under a project-less path.
    if let Some(at) = segments.iter().position(|segment| *segment == "_git")
        && segments.get(at + 1).is_some_and(|repo| !repo.is_empty())
    {
        return Some(at + 2);
    }
    let page = segments.get(2).copied()?;
    if segments[0].is_empty() || segments[1].is_empty() {
        return None;
    }
    if host.contains("bitbucket") {
        return matches!(
            page,
            "src" | "branches" | "commits" | "pull-requests" | "issues" | "downloads" | "pipelines"
        )
        .then_some(2);
    }
    if host.contains("github") {
        return matches!(
            page,
            "tree"
                | "blob"
                | "blame"
                | "raw"
                | "pull"
                | "pulls"
                | "issues"
                | "commit"
                | "commits"
                | "releases"
                | "actions"
                | "wiki"
                | "compare"
        )
        .then_some(2);
    }
    // Forgejo and Gitea: `/o/r/src/branch/main/..`, `/o/r/src/commit/..`, `/o/r/src/tag/..`.
    if page == "src"
        && segments
            .get(3)
            .is_some_and(|kind| matches!(*kind, "branch" | "commit" | "tag"))
    {
        return Some(2);
    }
    None
}

/// Whether `url` is an SSH remote: `ssh://..` or the scp form `[user@]host:path`.
#[must_use]
pub fn is_ssh_url(url: &str) -> bool {
    let url = url.trim();
    if url
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("ssh://"))
    {
        return true;
    }
    if url.contains("://") || url.starts_with(['/', '.', '~']) {
        return false;
    }
    // `host:path`, where the host has no slash (so a Windows drive or a relative path is not one).
    url.split_once(':')
        .is_some_and(|(host, path)| !host.is_empty() && !host.contains('/') && !path.is_empty())
}

/// The HTTPS URL of the repository an SSH URL names (`git@github.com:o/r.git` is
/// `https://github.com/o/r.git`), for the retry after an SSH failure. A port, credentials and
/// the Azure DevOps SSH layout are handled. `None` when `url` is not an SSH URL.
#[must_use]
pub fn https_fallback_url(url: &str) -> Option<String> {
    if !is_ssh_url(url) {
        return None;
    }
    let mut https = normalize_remote_url(url)?;
    // `ssh://host:2222/..` had an SSH port, which means nothing to the web host.
    if let Some(rest) = https.strip_prefix("https://")
        && let Some((host, path)) = rest.split_once('/')
        && let Some((name, port)) = host.split_once(':')
        && port.chars().all(|c| c.is_ascii_digit())
    {
        https = format!("https://{name}/{path}");
    }
    if !https.contains("/_git/") {
        https.push_str(".git");
    }
    Some(https)
}

/// The host of a clone URL, lower-cased (`git@GitHub.com:o/r` is `github.com`).
#[must_use]
pub fn clone_url_host(url: &str) -> Option<String> {
    let normalized = normalize_remote_url(url)?;
    let rest = normalized.strip_prefix("https://")?;
    let host = rest.split_once('/')?.0;
    Some(
        host.split_once(':')
            .map_or(host, |(name, _)| name)
            .to_owned(),
    )
}

/// The project path a remote names on its host: `owner/name` for `git@github.com:owner/name.git`,
/// `group/sub/name` on GitLab. `None` for a remote with no path or text that is not a remote.
#[must_use]
pub fn remote_project_path(url: &str) -> Option<String> {
    let normalized = normalize_remote_url(url)?;
    let rest = normalized.strip_prefix("https://")?;
    let path = rest.split_once('/')?.1;
    (!path.is_empty()).then(|| path.to_owned())
}

/// The `(owner, name)` a clone of `url` is filed under by default. The name is the last path
/// segment without `.git`; the owner is the segments before it (a GitLab subgroup or an Azure
/// DevOps project joined with `-`, the `_git` marker dropped), so it is always one folder name.
/// A `file://` URL or a local path uses its last two segments. `None` when there is no
/// owner and name to find.
#[must_use]
pub fn clone_owner_and_name(url: &str) -> Option<(String, String)> {
    let url = crate::slashed(url.trim());
    let url = url.as_ref();
    let local = crate::is_absolute_path(url);
    let path = if let Some(path) = url.strip_prefix("file://") {
        path.to_owned()
    } else if local {
        url.to_owned()
    } else {
        let normalized = normalize_remote_url(url)?;
        let rest = normalized.strip_prefix("https://")?;
        rest.split_once('/')?.1.to_owned()
    };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != "_git")
        .collect();
    let name = segments.pop()?;
    if segments.is_empty() {
        return None;
    }
    // A local path can be deep: its owner is the folder just above.
    if local || url.starts_with("file://") {
        let owner = segments.pop()?;
        return Some((owner.to_owned(), name.to_owned()));
    }
    Some((segments.join("-"), name.to_owned()))
}

/// Where a clone job is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CloneState {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl CloneState {
    /// Whether nothing more will happen to the job.
    #[must_use]
    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// A clone job as it stands: what `repository.cloneStatus` answers, and the first item of
/// `repository.subscribeClone`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloneStatus {
    pub job_id: JobId,
    pub state: CloneState,
    /// What is cloned, with any credentials removed.
    pub url: String,
    /// The folder the clone goes to.
    pub destination: String,
    /// The latest phase git reported (`Receiving objects`, `Resolving deltas`, ...).
    #[serde(default)]
    pub phase: Option<String>,
    /// The latest percentage of that phase, when git gave one.
    #[serde(default)]
    pub percent: Option<u8>,
    /// What the job said, oldest first: that it retried over HTTPS, and why.
    pub output: Vec<String>,
    /// The registered repository and primary checkout, once `Completed`.
    #[serde(default)]
    pub result: Option<AddedFolder>,
    /// Why it `Failed`.
    #[serde(default)]
    pub error: Option<String>,
}

/// One thing a clone job reports on `repository.subscribeClone`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CloneEvent {
    /// Sent first, whenever you join: the job as it stands.
    Snapshot { status: CloneStatus },
    /// Git moved: a phase, and its percentage when git gave one.
    Progress { phase: String, percent: Option<u8> },
    /// A line of the job's own output.
    Output { line: String },
    /// Cloned and registered. The stream ends.
    Finished { result: AddedFolder },
    /// Failed; the partial folder is gone. The stream ends.
    Failed { message: String },
    /// Cancelled; the partial folder is gone. The stream ends.
    Cancelled,
}

/// What `repository.clone` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
// One value per `repository.clone` call: the size gap between the variants costs nothing.
#[allow(clippy::large_enum_variant)]
pub enum CloneStart {
    /// A job was queued; follow it with `repository.subscribeClone` or `repository.cloneStatus`.
    #[serde(rename_all = "camelCase")]
    Started { job_id: JobId, destination: String },
    /// The repository is registered and its primary checkout exists on disk: nothing was
    /// cloned. `path` is that checkout's folder.
    #[serde(rename_all = "camelCase")]
    Already { result: AddedFolder, path: String },
}

#[cfg(test)]
mod tests {
    use super::remote_project_path;

    #[test]
    fn a_remotes_project_path_is_the_same_in_every_spelling() {
        for raw in [
            "git@github.com:Acme/app.git",
            "https://github.com/Acme/app",
            "ssh://git@github.com/Acme/app.git",
        ] {
            assert_eq!(
                remote_project_path(raw).as_deref(),
                Some("Acme/app"),
                "{raw}"
            );
        }
        assert_eq!(
            remote_project_path("https://gitlab.com/g/sub/app.git").as_deref(),
            Some("g/sub/app")
        );
        assert_eq!(remote_project_path("not a remote"), None);
    }

    use super::*;

    #[test]
    fn web_pages_become_clone_urls() {
        for (given, want) in [
            (
                "https://github.com/o/r/tree/main/src",
                "https://github.com/o/r",
            ),
            (
                "https://github.com/o/r/blob/main/README.md#L3",
                "https://github.com/o/r",
            ),
            ("https://github.com/o/r/pull/12", "https://github.com/o/r"),
            (
                "https://gitlab.com/group/sub/proj/-/tree/main",
                "https://gitlab.com/group/sub/proj",
            ),
            (
                "https://gitlab.com/g/p/-/merge_requests/3",
                "https://gitlab.com/g/p",
            ),
            (
                "https://dev.azure.com/org/proj/_git/repo?path=%2Fsrc&version=GBmain",
                "https://dev.azure.com/org/proj/_git/repo",
            ),
            (
                "https://dev.azure.com/org/proj/_git/repo/commit/abc",
                "https://dev.azure.com/org/proj/_git/repo",
            ),
            (
                "https://bitbucket.org/ws/repo/src/main/lib",
                "https://bitbucket.org/ws/repo",
            ),
            (
                "https://codeberg.org/o/r/src/branch/main",
                "https://codeberg.org/o/r",
            ),
        ] {
            assert_eq!(normalize_clone_url(given), want, "{given}");
        }
    }

    #[test]
    fn plain_git_urls_are_untouched() {
        for given in [
            "https://github.com/o/r",
            "https://github.com/o/r.git",
            "git@github.com:o/r.git",
            "ssh://git@host:2222/o/r.git",
            "file:///tmp/o/r.git",
            "/tmp/o/r.git",
            "https://gitlab.com/g/s/p.git",
            "https://dev.azure.com/org/proj/_git/repo",
            "https://example.com/tree/blob/thing",
        ] {
            assert_eq!(normalize_clone_url(given), given, "{given}");
        }
        assert_eq!(
            normalize_clone_url("  git@github.com:o/r.git \n"),
            "git@github.com:o/r.git"
        );
    }

    #[test]
    fn ssh_urls_have_an_https_twin() {
        for (ssh, https) in [
            ("git@github.com:o/r.git", "https://github.com/o/r.git"),
            ("git@github.com:o/r", "https://github.com/o/r.git"),
            (
                "ssh://git@gitlab.com/g/s/p.git",
                "https://gitlab.com/g/s/p.git",
            ),
            (
                "ssh://git@git.example.com:2222/o/r.git",
                "https://git.example.com/o/r.git",
            ),
            (
                "git@ssh.dev.azure.com:v3/org/proj/repo",
                "https://dev.azure.com/org/proj/_git/repo",
            ),
        ] {
            assert!(is_ssh_url(ssh), "{ssh}");
            assert_eq!(https_fallback_url(ssh).as_deref(), Some(https), "{ssh}");
        }
        for not_ssh in [
            "https://github.com/o/r.git",
            "file:///tmp/r.git",
            "/tmp/r.git",
            "./r",
        ] {
            assert!(!is_ssh_url(not_ssh), "{not_ssh}");
            assert_eq!(https_fallback_url(not_ssh), None, "{not_ssh}");
        }
    }

    #[test]
    fn the_default_destination_names_owner_and_name() {
        let pair = |url: &str| clone_owner_and_name(url);
        let want = |o: &str, n: &str| Some((o.to_owned(), n.to_owned()));
        assert_eq!(pair("git@github.com:Octo/Repo.git"), want("Octo", "Repo"));
        assert_eq!(pair("https://github.com/o/r"), want("o", "r"));
        assert_eq!(pair("https://gitlab.com/g/sub/p.git"), want("g-sub", "p"));
        assert_eq!(
            pair("https://dev.azure.com/org/proj/_git/repo"),
            want("org-proj", "repo")
        );
        assert_eq!(pair("file:///tmp/x/own/thing.git"), want("own", "thing"));
        assert_eq!(pair("https://github.com/lonely"), None);
        assert_eq!(pair("not a url"), None);
    }

    #[test]
    fn hosts_come_from_any_spelling() {
        assert_eq!(
            clone_url_host("git@GitHub.com:o/r.git").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            clone_url_host("ssh://git@h.example:22/o/r").as_deref(),
            Some("h.example")
        );
        assert_eq!(clone_url_host("/tmp/x"), None);
    }

    #[test]
    fn events_have_a_stable_wire_form() -> Result<(), serde_json::Error> {
        let progress = CloneEvent::Progress {
            phase: "Receiving objects".to_owned(),
            percent: Some(40),
        };
        assert_eq!(
            serde_json::to_value(&progress)?,
            serde_json::json!({"type": "progress", "phase": "Receiving objects", "percent": 40})
        );
        assert_eq!(
            serde_json::to_value(CloneEvent::Cancelled)?,
            serde_json::json!({"type": "cancelled"})
        );
        Ok(())
    }
}
