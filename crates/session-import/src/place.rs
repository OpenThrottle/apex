//! Where a session's chat runs: the registered checkout at the session's folder, or nowhere (a
//! history-only chat, with the reason). Registering a folder that is a Git checkout nobody has
//! registered yet goes through the store path adding a folder by hand uses; a project is never
//! created or changed.

use std::path::{Path, PathBuf};

use ot_git::{Git, current_branch, default_branch, main_checkout, origin_url, toplevel};
use ot_store::Store;
use ot_store::domain::{
    CheckoutId, CheckoutKind, NewCheckout, NewRepository, is_local_path_remote,
    normalize_remote_url,
};
use tokio_util::sync::CancellationToken;

/// Why a chat cannot be resumed in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryReason {
    /// The session file names no folder.
    NoFolder,
    /// The folder no longer exists: "no longer on this Mac".
    FolderGone,
    /// It ran in a subfolder of a checkout (not its root).
    Subfolder,
    /// The folder is not a Git repository.
    NotGit,
}

impl HistoryReason {
    /// The stored form (`chats.import_history_reason`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoFolder => "no_folder",
            Self::FolderGone => "folder_gone",
            Self::Subfolder => "subfolder",
            Self::NotGit => "not_git",
        }
    }

    /// The sentence the UI shows.
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::NoFolder => "The session does not record its folder",
            Self::FolderGone => "No longer on this Mac",
            Self::Subfolder => "Ran in a subfolder of a repository",
            Self::NotGit => "Not a Git repository",
        }
    }
}

/// What a session's folder comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// The chat targets this checkout and resumes the session there.
    Checkout(CheckoutId),
    HistoryOnly(HistoryReason),
}

/// Decides [`Placement`]s, asking git about a folder and registering it when it is a checkout root.
#[derive(Clone, Debug)]
pub struct Placer {
    git: Git,
}

impl Placer {
    #[must_use]
    pub fn new(git: Git) -> Self {
        Self { git }
    }

    /// The placement of a session that ran in `folder`.
    pub async fn place(&self, store: &Store, folder: Option<&Path>) -> anyhow::Result<Placement> {
        let Some(folder) = folder else {
            return Ok(Placement::HistoryOnly(HistoryReason::NoFolder));
        };
        let Ok(dir) = tokio::fs::canonicalize(folder)
            .await
            .map(ot_platform::files::plain)
        else {
            return Ok(Placement::HistoryOnly(HistoryReason::FolderGone));
        };
        if !dir.is_dir() {
            return Ok(Placement::HistoryOnly(HistoryReason::FolderGone));
        }
        let cancel = CancellationToken::new();
        let Some(top) = toplevel(&self.git, &dir, &cancel).await? else {
            return Ok(Placement::HistoryOnly(HistoryReason::NotGit));
        };
        // `toplevel` is already canonical in git's eyes; compare as folders.
        let top = tokio::fs::canonicalize(&top)
            .await
            .map(ot_platform::files::plain)
            .unwrap_or(top);
        if top != dir {
            return Ok(Placement::HistoryOnly(HistoryReason::Subfolder));
        }
        let main = main_checkout(&self.git, &dir, &cancel)
            .await?
            .map(|m| ot_platform::files::canonicalize(&m).unwrap_or(m));
        let main = main.unwrap_or_else(|| dir.clone());
        let (repository, primary) = self.register(store, &main, &cancel).await?;
        if main == dir {
            return Ok(Placement::Checkout(primary));
        }
        // A linked worktree: its own checkout of the main repository.
        let branch = current_branch(&self.git, &dir, &cancel).await?;
        let checkout = store
            .register_checkout(NewCheckout {
                repository_id: repository,
                kind: CheckoutKind::Worktree,
                path: path_text(&dir),
                branch,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok(Placement::Checkout(checkout.id))
    }

    /// The repository and checkout at `dir`, registered now when they are not yet.
    async fn register(
        &self,
        store: &Store,
        dir: &Path,
        cancel: &CancellationToken,
    ) -> anyhow::Result<(ot_store::domain::RepositoryId, CheckoutId)> {
        // Lenient, as discovery is: an `origin` that is not a remote URL the store accepts
        // registers the repository with no remote.
        let remote = origin_url(&self.git, dir, cancel)
            .await?
            .filter(|url| normalize_remote_url(url).is_some() && !is_local_path_remote(url));
        let default_branch = default_branch(&self.git, dir, cancel).await?;
        let branch = current_branch(&self.git, dir, cancel).await?;
        let name = remote
            .as_deref()
            .and_then(normalize_remote_url)
            .and_then(|url| url.rsplit('/').next().map(str::to_owned))
            .filter(|name| !name.trim().is_empty())
            .or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "repository".to_owned());
        let (repository, checkout) = store
            .register_folder(
                NewRepository {
                    id: None,
                    name,
                    remote_url: remote,
                    default_branch,
                },
                &path_text(dir),
                branch,
            )
            .await?;
        Ok((repository.id, checkout.id))
    }
}

fn path_text(path: &Path) -> String {
    PathBuf::from(path).to_string_lossy().into_owned()
}
