//! Repositories and their checkouts: the folders on disk a repository lives in.

use std::borrow::Cow;
use std::fmt;
use std::path::{Component, Path, Prefix};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{CheckoutId, Patch, RepositoryId, StatusParseError, UnixMillis};

/// A repository: one project's identity, however many folders it is checked out in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    pub id: RepositoryId,
    pub name: String,
    /// The normalized remote (see [`normalize_remote_url`]); none for a local-only repository.
    pub remote_url: Option<String>,
    pub default_branch: Option<String>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
    /// When it was archived (hidden from pickers and lists, history kept; ADR-25); none if active.
    pub archived_at: Option<UnixMillis>,
}

/// A partial update of a repository: a `None` or [`Patch::Keep`] field is left alone, and
/// [`Patch::Clear`] on the default branch forgets it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryPatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub default_branch: Patch<String>,
}

/// What a caller supplies to register a repository.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewRepository {
    #[serde(default)]
    pub id: Option<RepositoryId>,
    pub name: String,
    /// Any form of the remote (`git@host:org/repo.git`, `https://...`); stored normalized.
    #[serde(default)]
    pub remote_url: Option<String>,
    #[serde(default)]
    pub default_branch: Option<String>,
}

/// What a checkout is to its repository: its main folder, a git worktree of it, or another
/// independent clone of the same remote.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckoutKind {
    /// The folder runs and chats branch worktrees from; a repository has at most one.
    Primary,
    Worktree,
    /// A second clone of a registered remote (plan 450b05c3): a target in its own right, but never
    /// branched from and never cleaned up.
    Clone,
}

impl CheckoutKind {
    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Worktree => "worktree",
            Self::Clone => "clone",
        }
    }
}

impl FromStr for CheckoutKind {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [Self::Primary, Self::Worktree, Self::Clone]
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

impl fmt::Display for CheckoutKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A folder a repository is checked out in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkout {
    pub id: CheckoutId,
    pub repository_id: RepositoryId,
    pub kind: CheckoutKind,
    /// Absolute and normalized (see [`normalize_path`]); unique across checkouts.
    pub path: String,
    pub branch: Option<String>,
    pub display_name: String,
    /// Whether OpenThrottle's curated skills may be projected into this folder on runs.
    pub foreign_skill_injection_enabled: bool,
    /// Whether the daemon made this worktree itself (OT plan 4ae66d2c); only managed worktrees are ever
    /// cleaned up.
    pub managed: bool,
    /// Derived, never stored: an unsettled plan run works in this checkout.
    pub busy: bool,
    /// When its folder was found gone (OT plan a2a61f62); none while it is there. Pickers hide a
    /// missing checkout, and the folder returning at the same path clears it. It is never a
    /// reason to deregister: that is the user's act.
    #[serde(default)]
    pub missing_since: Option<UnixMillis>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// What a caller supplies to register a checkout. Registering a path again updates the checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewCheckout {
    pub repository_id: RepositoryId,
    pub kind: CheckoutKind,
    pub path: String,
    #[serde(default)]
    pub branch: Option<String>,
    /// Defaults to the path's last folder name.
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub foreign_skill_injection_enabled: bool,
    /// The daemon made this worktree (the runner sets it); registering a path again never
    /// downgrades a managed checkout.
    #[serde(default)]
    pub managed: bool,
}

/// What a path resolved to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedCheckout {
    pub checkout: Checkout,
    pub repository: Repository,
}

/// What `repository.addFolder` registered: the repository and the folder's primary checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddedFolder {
    pub repository: Repository,
    pub checkout: Checkout,
    /// The folder's `origin` when it is a local path (`../api`, `/srv/api`, see
    /// [`is_local_path_remote`]): not a remote, so the repository registered without one, and a
    /// UI can say why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_origin: Option<String>,
}

/// A path that cannot name a checkout.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("{0:?} is not an absolute path")]
    NotAbsolute(String),
    #[error("the filesystem root cannot be a checkout")]
    Root,
}

/// Tidy an absolute path lexically (no filesystem access): drop `.`, empty parts and trailing
/// slashes, and fold `..`. The root itself is refused, since every path would resolve into it.
///
/// On Windows it comes out as `C:/a/b`: with `/`, which every program there takes too and which
/// git prints, so a path splits into its parts the same way on every system.
pub fn normalize_path(path: &str) -> Result<String, PathError> {
    let path = path.trim();
    // `/a` is a path on the daemon's own drive there.
    if !Path::new(path).is_absolute() && !path.starts_with('/') {
        return Err(PathError::NotAbsolute(path.to_owned()));
    }
    let mut parts: Vec<&str> = Vec::new();
    // What is before the root: a drive or a share, on Windows only.
    let mut start = String::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => parts.extend(part.to_str()),
            Component::ParentDir => {
                parts.pop();
            }
            Component::Prefix(prefix) => {
                start = match prefix.kind() {
                    Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                        format!("{}:", char::from(drive.to_ascii_uppercase()))
                    }
                    Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                        let (server, share) = (server.to_string_lossy(), share.to_string_lossy());
                        format!("//{server}/{share}")
                    }
                    _ => return Err(PathError::NotAbsolute(path.to_owned())),
                };
            }
            Component::RootDir | Component::CurDir => {}
        }
    }
    if parts.is_empty() {
        return Err(PathError::Root);
    }
    Ok(format!("{start}/{}", parts.join("/")))
}

/// `path` as the store writes it ([`normalize_path`]), to compare with a stored one. A path that has
/// no such form is given as it is.
#[must_use]
pub fn stored_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    normalize_path(&text).unwrap_or_else(|_| text.into_owned())
}

/// Whether `path` starts with a Windows drive (`C:\x`, and `C:x`, which is relative to a folder
/// only that machine knows).
#[must_use]
pub fn has_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
}

/// Whether `path` is absolute on the system it comes from, which need not be this one: an app
/// shows the paths of a daemon on another machine.
#[must_use]
pub fn is_absolute_path(path: &str) -> bool {
    path.starts_with('/')
        || path.starts_with(r"\\")
        || (has_drive(path) && matches!(path.as_bytes().get(2), Some(b'/' | b'\\')))
}

/// An absolute Windows path as [`normalize_path`] writes one, so it splits and compares like the
/// path of a checkout: `/` between its parts and the drive in upper case. Any other text is
/// returned as it is, since `\` is a letter of a name elsewhere.
#[must_use]
pub fn slashed(path: &str) -> Cow<'_, str> {
    if path.starts_with('/') || !is_absolute_path(path) {
        return Cow::Borrowed(path);
    }
    let mut path = path.replace('\\', "/");
    if has_drive(&path) {
        path[..1].make_ascii_uppercase();
    }
    Cow::Owned(path)
}

/// Whether git reads `raw` as a path on this machine rather than a remote: an absolute or
/// relative path (`/srv/api`, `../api`, `api`, `~/api`). Git takes a `host:path` with no `/`
/// before the colon as scp syntax and anything with `://` as a URL; neither is a local path, and
/// a `file://` URL is a remote [`normalize_remote_url`] accepts.
#[must_use]
pub fn is_local_path_remote(raw: &str) -> bool {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains("://") {
        return false;
    }
    match raw.find(':') {
        None => true,
        // `C:/src/api`: git on Windows takes one letter for a drive.
        Some(1) if cfg!(windows) => true,
        Some(colon) => raw[..colon].contains('/'),
    }
}

/// The canonical https form of a git remote, so every spelling of one remote is the same
/// repository: ssh and scp forms become https, credentials, `.git` and trailing slashes go, and
/// the host is lower-cased; a `file://` remote keeps its path. `None` when the text is not a remote with a host and a path.
#[must_use]
pub fn normalize_remote_url(raw: &str) -> Option<String> {
    let mut url = raw.trim().to_owned();
    if url.is_empty() {
        return None;
    }
    // A repository on this machine (`file:///srv/git/r.git`) is its own remote: only the
    // trailing `.git` and slashes are tidied.
    if let Some(path) = url.strip_prefix("file://") {
        let path = path.trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let path = path.trim_end_matches('/');
        // `file://C:/r.git` is how git for Windows writes what others do as `file:///C:/r.git`.
        let path = match path.strip_prefix('/') {
            Some(drive) if has_drive(drive) => drive,
            _ => path,
        };
        let least = if has_drive(path) { 3 } else { 1 };
        return (is_absolute_path(path) && path.len() > least)
            .then(|| format!("file://{}", slashed(path)));
    }
    if let Some(rest) = url.strip_prefix("git@")
        && let Some((host, path)) = rest.split_once(':')
        && !host.contains('/')
    {
        url = format!("https://{host}/{path}");
    }
    for scheme in ["ssh://", "http://", "https://", "git://"] {
        if let Some(rest) = url.strip_prefix(scheme) {
            // Drop credentials (`user@`, `user:token@`) from the authority.
            let (authority, path) = rest.split_once('/')?;
            let host = authority
                .rsplit_once('@')
                .map_or(authority, |(_, host)| host);
            url = format!("https://{host}/{path}");
            break;
        }
    }
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let path = path.trim_end_matches('/');
    if host.is_empty() || path.is_empty() {
        return None;
    }
    let host = host.to_lowercase();
    // Azure DevOps ssh v3 (`git@ssh.dev.azure.com:v3/org/project/repo`) names the same repository
    // as `https://dev.azure.com/org/project/_git/repo`.
    if host == "ssh.dev.azure.com"
        && let Some(rest) = path.strip_prefix("v3/")
    {
        let parts: Vec<&str> = rest.split('/').collect();
        if let [org, project, repo] = parts[..]
            && !org.is_empty()
            && !project.is_empty()
            && !repo.is_empty()
        {
            return Some(format!("https://dev.azure.com/{org}/{project}/_git/{repo}"));
        }
    }
    Some(format!("https://{host}/{path}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_windows_path_is_read_on_every_system() {
        for path in [r"c:\a\b", "C:/a/b", r"\\pc\share"] {
            assert!(is_absolute_path(path), "{path}");
        }
        for path in ["C:a", r"a\b", r"\a", "a/b", "", "https://a"] {
            assert!(!is_absolute_path(path), "{path}");
            assert_eq!(slashed(path), path);
        }
        assert_eq!(slashed(r"c:\a\b"), "C:/a/b");
        assert_eq!(slashed(r"\\pc\share"), "//pc/share");
        assert_eq!(slashed(r"/a\b"), r"/a\b");
        assert_eq!(
            normalize_remote_url(r"file://c:\r.git").as_deref(),
            normalize_remote_url("file:///C:/r").as_deref()
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths_keep_their_drive_or_share() {
        let tidy = |path| normalize_path(path);
        assert_eq!(tidy(r"c:\a\.\b\..\C\"), Ok("C:/a/C".to_owned()));
        assert_eq!(tidy("C:/a/b"), Ok("C:/a/b".to_owned()));
        assert_eq!(tidy(r"\\?\C:\a"), Ok("C:/a".to_owned()));
        assert_eq!(tidy(r"\\pc\code\a"), Ok("//pc/code/a".to_owned()));
        assert_eq!(tidy(r"C:\"), Err(PathError::Root));
        assert_eq!(tidy("/a/b"), Ok("/a/b".to_owned()));
        for path in [r"a\b", r"C:a", r"\a"] {
            assert!(
                matches!(tidy(path), Err(PathError::NotAbsolute(_))),
                "{path}"
            );
        }
        assert!(is_local_path_remote("C:/src/api"));
    }

    #[cfg(unix)]
    #[test]
    fn paths_are_tidied_and_must_be_absolute() {
        assert_eq!(normalize_path("/a/b/"), Ok("/a/b".to_owned()));
        assert_eq!(normalize_path("/a//b/./c/../d"), Ok("/a/b/d".to_owned()));
        assert_eq!(
            normalize_path("a/b"),
            Err(PathError::NotAbsolute("a/b".to_owned()))
        );
        assert_eq!(normalize_path("/"), Err(PathError::Root));
        assert_eq!(normalize_path("/a/.."), Err(PathError::Root));
    }

    #[test]
    fn local_path_origins_are_told_from_remotes() {
        for local in [
            "../other",
            "/abs/path",
            "./api",
            "api",
            "~/src/api",
            "/srv/a:b",
        ] {
            assert!(is_local_path_remote(local), "{local}");
        }
        for remote in [
            "git@github.com:org/repo.git",
            "host:org/repo",
            "https://github.com/org/repo",
            "file:///srv/git/r.git",
            "",
        ] {
            assert!(!is_local_path_remote(remote), "{remote}");
        }
    }

    #[test]
    fn every_spelling_of_a_remote_normalizes_alike() {
        let want = Some("https://github.com/org/repo".to_owned());
        for raw in [
            "git@github.com:org/repo.git",
            "ssh://git@GitHub.com/org/repo.git",
            "http://github.com/org/repo/",
            "https://user:tok@github.com/org/repo.git",
            "https://github.com/org/repo",
        ] {
            assert_eq!(normalize_remote_url(raw), want, "{raw}");
        }
        assert_eq!(normalize_remote_url(""), None);
        assert_eq!(normalize_remote_url("/local/path"), None);
        assert_eq!(normalize_remote_url("https://github.com"), None);
        assert_eq!(
            normalize_remote_url("file:///srv/git/r.git/"),
            Some("file:///srv/git/r".to_owned())
        );
        assert_eq!(normalize_remote_url("file://"), None);
    }

    #[test]
    fn azure_devops_remotes_normalize_to_the_https_git_form() {
        let want = Some("https://dev.azure.com/org/project/_git/repo".to_owned());
        for raw in [
            "https://dev.azure.com/org/project/_git/repo",
            "https://org@dev.azure.com/org/project/_git/repo",
            "https://user:tok@dev.azure.com/org/project/_git/repo/",
            "git@ssh.dev.azure.com:v3/org/project/repo",
            "ssh://git@ssh.dev.azure.com/v3/org/project/repo",
            "git@SSH.dev.azure.com:v3/org/project/repo.git",
        ] {
            assert_eq!(normalize_remote_url(raw), want, "{raw}");
        }
        // The legacy host keeps its own form, and a malformed v3 path is left alone.
        assert_eq!(
            normalize_remote_url("https://org.visualstudio.com/project/_git/repo"),
            Some("https://org.visualstudio.com/project/_git/repo".to_owned())
        );
        assert_eq!(
            normalize_remote_url("git@ssh.dev.azure.com:v3/org/repo"),
            Some("https://ssh.dev.azure.com/v3/org/repo".to_owned())
        );
    }

    #[test]
    fn kinds_round_trip_and_match_serde() -> Result<(), Box<dyn std::error::Error>> {
        for kind in [
            CheckoutKind::Primary,
            CheckoutKind::Worktree,
            CheckoutKind::Clone,
        ] {
            assert_eq!(kind.as_str().parse::<CheckoutKind>()?, kind);
            assert_eq!(serde_json::to_string(&kind)?, format!("\"{kind}\""));
        }
        Ok(())
    }
}
