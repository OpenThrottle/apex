//! Whether a v1 primary checkout is one apex can use: a folder that is a git work tree whose
//! `origin` is the repository's remote. v1 let a repository register its parent folder as a
//! primary checkout, which every `gh` or `git` call run in it then failed on.
//!
//! The answers are worked out before the import's transaction opens, so git never runs while the
//! SQLite file is locked.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Context;
use ot_git::Git;
use ot_store::domain::normalize_remote_url;
use tokio_util::sync::CancellationToken;

use crate::v1::Snapshot;

/// How the importer treats a v1 primary checkout's folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Checkouts {
    /// Ask git about every primary: not a git work tree, or another repository's `origin`, is
    /// skipped.
    #[default]
    Verify,
    /// Take every primary as v1 has it, without looking at the disk. For tests that use paths
    /// that do not exist.
    Trust,
}

/// For each v1 primary checkout id that is unusable, why, as a clause that follows the path.
#[derive(Debug, Default)]
pub(crate) struct Unusable(HashMap<String, String>);

impl Unusable {
    /// Why the primary checkout `id` cannot be imported; `None` when it can.
    pub(crate) fn reason(&self, id: &str) -> Option<&str> {
        self.0.get(id).map(String::as_str)
    }
}

/// Look at every live primary checkout in `snapshot`.
pub(crate) async fn unusable(snapshot: &Snapshot, mode: Checkouts) -> anyhow::Result<Unusable> {
    let mut found = Unusable::default();
    if mode == Checkouts::Trust {
        return Ok(found);
    }
    let git = Git::new("git");
    let cancel = CancellationToken::new();
    for checkout in &snapshot.checkouts {
        if checkout.deleted
            || checkout.kind != "primary"
            || !Path::new(&checkout.path).is_absolute()
        {
            continue;
        }
        let remote = snapshot
            .repositories
            .iter()
            .find(|repo| repo.id == checkout.repository_id)
            .and_then(|repo| repo.remote_url.as_deref());
        if let Some(why) = problem(&git, &checkout.path, remote, &cancel).await? {
            found.0.insert(checkout.id.clone(), why);
        }
    }
    Ok(found)
}

async fn problem(
    git: &Git,
    path: &str,
    remote: Option<&str>,
    cancel: &CancellationToken,
) -> anyhow::Result<Option<String>> {
    let dir = Path::new(path);
    if !dir.is_dir() {
        return Ok(Some("is not a folder on this machine".to_owned()));
    }
    let top = ot_git::toplevel(git, dir, cancel)
        .await
        .with_context(|| format!("asking git about {path}"))?;
    if top.is_none() {
        return Ok(Some("is not a git repository".to_owned()));
    }
    let origin = ot_git::origin_url(git, dir, cancel)
        .await
        .with_context(|| format!("asking git about {path}"))?;
    Ok(mismatch(remote, origin.as_deref()))
}

/// Both remotes known and naming different repositories once normalized.
fn mismatch(remote: Option<&str>, origin: Option<&str>) -> Option<String> {
    let (remote, origin) = (remote?, origin?);
    let (wanted, found) = (normalize_remote_url(remote)?, normalize_remote_url(origin)?);
    (!wanted.eq_ignore_ascii_case(&found))
        .then(|| format!("has origin {origin}, not the repository's {remote}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings_of_one_remote_match_and_unknown_sides_do_not_mismatch() {
        let remote = Some("https://github.com/Acme/App");
        assert_eq!(mismatch(remote, Some("git@github.com:acme/app.git")), None);
        assert_eq!(mismatch(remote, None), None);
        assert_eq!(mismatch(None, Some("git@github.com:acme/app.git")), None);
        assert!(mismatch(remote, Some("git@github.com:acme/other.git")).is_some());
    }
}
