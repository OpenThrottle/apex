//! `fs.listDirectories`: one level of the host's folders, read-only, for a remote client that
//! cannot see the machine's disk (a phone choosing where a repository lives).
//!
//! It lists one level per call and resolves the requested path with symlinks followed once up
//! front, so a link can never make a loop. A child that is a symlink to a directory is listed and
//! flagged (`isSymlink`) but its target is only read for `.git` and the registered-path check. A
//! child the daemon cannot look into is an entry with `error`, not a failed call.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use ot_api::domain::RepositoryId;
use ot_api::{ApiError, DirectoryEntry, DirectoryListing, LIST_DIRECTORIES_MAX};
use ot_store::Store;

use crate::rpc::store_error;

type Result<T> = std::result::Result<T, jsonrpsee::types::ErrorObjectOwned>;

/// The host's home folder from `HOME`, when it is set and absolute.
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
}

/// List the child directories of `path` (the home folder when `None`).
pub(crate) async fn list_directories(
    store: &Store,
    path: Option<&str>,
) -> Result<DirectoryListing> {
    let requested = match path.map(str::trim) {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => {
            home_dir().ok_or_else(|| ApiError::Invalid("the host has no home folder".to_owned()))?
        }
    };
    if !requested.is_absolute() {
        return Err(
            ApiError::Invalid(format!("{} is not an absolute path", requested.display())).into(),
        );
    }
    // Registered checkouts by path, to mark the children (paths are stored normalized).
    let registered: HashMap<String, RepositoryId> = store
        .list_checkouts(None)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|checkout| (checkout.path, checkout.repository_id))
        .collect();
    tokio::task::spawn_blocking(move || list_blocking(&requested, &registered))
        .await
        .map_err(|err| ApiError::Internal(format!("listing folders: {err}")))?
}

fn list_blocking(
    requested: &Path,
    registered: &HashMap<String, RepositoryId>,
) -> Result<DirectoryListing> {
    let dir = std::fs::canonicalize(requested).map_err(|err| {
        ApiError::Invalid(format!("{} cannot be used: {err}", requested.display()))
    })?;
    let read = std::fs::read_dir(&dir).map_err(|err| {
        let why = if dir.is_dir() {
            err.to_string()
        } else {
            "not a folder".to_owned()
        };
        ApiError::Invalid(format!("{} cannot be listed: {why}", dir.display()))
    })?;

    // Names of every child directory first, so the cap keeps the first by name, not by whatever
    // order the disk returns.
    let mut children: Vec<(String, bool)> = Vec::new();
    for entry in read {
        let Ok(entry) = entry else { continue };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let is_symlink = kind.is_symlink();
        // A symlink counts when it points at a directory; a broken one is skipped.
        let is_dir = if is_symlink {
            std::fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir())
        } else {
            kind.is_dir()
        };
        if is_dir {
            children.push((entry.file_name().to_string_lossy().into_owned(), is_symlink));
        }
    }
    children.sort_by(|(a, _), (b, _)| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)));
    let truncated = children.len() > LIST_DIRECTORIES_MAX;
    children.truncate(LIST_DIRECTORIES_MAX);

    let entries = children
        .into_iter()
        .map(|(name, is_symlink)| entry(&dir, name, is_symlink, registered))
        .collect();
    Ok(DirectoryListing {
        path: dir.to_string_lossy().into_owned(),
        parent: dir.parent().map(|p| p.to_string_lossy().into_owned()),
        entries,
        truncated,
    })
}

fn entry(
    parent: &Path,
    name: String,
    is_symlink: bool,
    registered: &HashMap<String, RepositoryId>,
) -> DirectoryEntry {
    let path = parent.join(&name);
    let mut out = DirectoryEntry {
        hidden: name.starts_with('.'),
        path: path.to_string_lossy().into_owned(),
        name,
        is_git_repository: false,
        is_symlink,
        registered_repository_id: None,
        error: None,
    };
    // `.git` is looked at by `stat` through the folder, which also fails when the folder cannot
    // be searched: that is the "cannot read it" signal, without opening every folder.
    match std::fs::symlink_metadata(path.join(".git")) {
        Ok(_) => out.is_git_repository = true,
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            out.error = Some(err.to_string());
            return out;
        }
    }
    let real = if is_symlink {
        std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone())
    } else {
        path
    };
    out.registered_repository_id = registered.get(real.to_string_lossy().as_ref()).copied();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_must_be_absolute() {
        // Whatever HOME is on this machine, the result is absolute or none.
        assert!(home_dir().is_none_or(|home| home.is_absolute()));
    }

    #[test]
    fn sorts_ignoring_case_and_flags_hidden() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        for name in ["beta", "Alpha", ".hidden", "alpha2"] {
            std::fs::create_dir(dir.path().join(name))?;
        }
        std::fs::write(dir.path().join("file"), "x")?;
        let listing =
            list_blocking(dir.path(), &HashMap::new()).map_err(|err| anyhow::anyhow!("{err:?}"))?;
        let names: Vec<_> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, [".hidden", "Alpha", "alpha2", "beta"]);
        assert!(listing.entries[0].hidden);
        assert!(!listing.truncated);
        Ok(())
    }
}
