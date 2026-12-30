//! Worktrees made while the first message of a new thread is typed (OT plan 01a2bf4f, decision
//! 13; the `prepare_while_typing` worktree setting, off by default), so sending does not wait for
//! the fetch and the checkout.
//!
//! A client asks for one per unsent message ([`PreparedWorktrees::prepare`]) and gets a token at
//! once. In the background, each repository gets a worktree at
//! `<worktrees root>/.prepared/<token>/<repository>` on the branch `ot-prepared/<token>`. Only git
//! runs, without hooks or a file system monitor: nothing is prepared for a repository with an
//! approved `create` command, or with a filter program in its own git configuration.
//!
//! The message carries the token, and its turn takes the set ([`PreparedWorktrees::take`]). Each
//! worktree that is still what would be made now ([`Recipe`], and the base at the same commit) is
//! moved to the folder and branch it would have had, and its `post-checkout` hook runs; submodules, registration and
//! the `setup` list follow as for any other. Whatever is not ready, or no longer matches, is
//! deleted and made as usual.
//!
//! One that is not sent is deleted after [`KEEP_UNSENT`], when the client asks for another or for
//! none, and at the next start of otd ([`PreparedWorktrees::clear_leftovers`]), which finds it in the
//! store's `prepared_worktrees`. Until it is taken over it is no checkout, so no list has it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ot_api::domain::{ProjectWorktreeDefaults, WorktreeSettings};
use ot_git::custom_worktree::{CommandKind, Decision, decide, read_config};
use ot_git::project_config::read_worktree_defaults;
use ot_git::{
    Git, Placement, branch_of, discard_prepared, has_own_filters, head, lock_repository, prepare,
    take_over_prepared,
};
use ot_store::domain::{
    PreparedWorktreeId, Repository, RepositoryId, WorktreeCommandKind, WorktreeRepository,
};
use ot_store::{PreparedWorktreeRow, Store, StoreError};
use tokio_util::sync::CancellationToken;

use crate::worktrees::{
    Selected, WorktreeError, repo_folders, resolve_base, select, sparse_of, thread_root,
};

/// How long a prepared worktree waits for its message.
pub const KEEP_UNSENT: Duration = Duration::from_secs(5 * 60);
/// The most unsent messages with a prepared worktree at once.
const MAX_DRAFTS: usize = 8;
/// The folder of prepared worktrees, under the worktrees root: on the volume they end up on.
const FOLDER: &str = ".prepared";
/// What their temporary branches start with.
const BRANCH_PREFIX: &str = "ot-prepared/";

/// Everything that decides what a new worktree of a repository holds. One prepared by another
/// recipe is not used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Recipe {
    primary: PathBuf,
    base: Option<String>,
    default_branch: Option<String>,
    start_from_remote: bool,
    sparse_patterns_path: String,
}

impl Recipe {
    pub(crate) fn new(
        repository: &Repository,
        primary: &Path,
        base: Option<&str>,
        settings: &WorktreeSettings,
    ) -> Self {
        Self {
            primary: primary.to_owned(),
            base: base.map(str::to_owned),
            default_branch: repository.default_branch.clone(),
            start_from_remote: settings.start_from_remote,
            sparse_patterns_path: settings.sparse_patterns_path.clone(),
        }
    }
}

/// One repository's prepared worktree, ready to be taken over.
#[derive(Clone, Debug)]
pub struct PreparedRepo {
    repository_id: RepositoryId,
    path: PathBuf,
    branch: String,
    recipe: Recipe,
    /// The ref it started from, and the commit that was then.
    base: String,
    commit: String,
    /// What there was to say about making it.
    notices: Vec<String>,
}

impl PreparedRepo {
    pub(crate) const fn repository_id(&self) -> RepositoryId {
        self.repository_id
    }

    /// Move it to `path` on `branch`, if `now` is the recipe it was made by and nothing changed
    /// since. `None` when it cannot be used: the worktree is then made as usual.
    pub(crate) async fn take_over(
        &self,
        store: &Store,
        git: &Git,
        now: &Recipe,
        (path, branch): (&Path, &str),
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<String>>, WorktreeError> {
        let primary = &self.recipe.primary;
        let skipped = |why: &str| {
            tracing::info!(path = %self.path.display(), why, "a prepared worktree was not used");
            Ok(None)
        };
        if self.recipe != *now {
            return skipped("the settings or the base changed");
        }
        let _locked = lock_repository(primary, cancel).await?;
        let base = format!("{}^{{commit}}", self.base);
        let base = git
            .output(
                primary,
                &["rev-parse", "--verify", "--quiet", &base],
                cancel,
            )
            .await?;
        if base.stdout.trim() != self.commit {
            return skipped("its base moved on");
        }
        if branch_of(git, &self.path, cancel).await.as_deref() != Some(self.branch.as_str())
            || head(git, &self.path, cancel).await? != self.commit
        {
            return skipped("it is not as it was made");
        }
        let from = (self.path.as_path(), self.branch.as_str());
        match take_over_prepared(git, primary, from, (path, branch), cancel).await {
            Ok(()) => {}
            Err(err) => {
                tracing::warn!(%err, path = %self.path.display(), "could not take over a prepared worktree");
                return Ok(None);
            }
        }
        tracing::info!(from = %self.path.display(), path = %path.display(), branch, "took over a prepared worktree");
        store
            .forget_prepared_worktree(&self.path.to_string_lossy())
            .await?;
        Ok(Some(self.notices.clone()))
    }
}

/// What an unsent message has.
struct Draft {
    token: PreparedWorktreeId,
    wanted: Vec<WorktreeRepository>,
    /// Stops the making, or the wait for the message.
    stop: CancellationToken,
    state: State,
}

enum State {
    Making,
    /// Nothing could be prepared; not tried again until the wait is over.
    Nothing,
    Ready(Vec<PreparedRepo>),
}

struct Inner {
    store: Store,
    /// Runs no hooks.
    git: Git,
    root: PathBuf,
    defaults: WorktreeSettings,
    keep: Duration,
    drafts: Mutex<HashMap<String, Draft>>,
}

/// The worktrees prepared for messages not sent yet. Cheap to clone; every clone is the same set.
#[derive(Clone)]
pub struct PreparedWorktrees {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for PreparedWorktrees {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedWorktrees")
            .field("root", &self.inner.root)
            .finish_non_exhaustive()
    }
}

impl PreparedWorktrees {
    /// `root` and `defaults` are what the turns' own worktrees are made with
    /// ([`crate::worktrees::create_turn_worktrees`]).
    #[must_use]
    pub fn new(store: Store, git: &Git, root: PathBuf, defaults: WorktreeSettings) -> Self {
        Self::keeping(store, git, root, defaults, KEEP_UNSENT)
    }

    /// [`Self::new`] with another wait than [`KEEP_UNSENT`], for tests.
    #[must_use]
    pub fn keeping(
        store: Store,
        git: &Git,
        root: PathBuf,
        defaults: WorktreeSettings,
        keep: Duration,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                git: git.without_hooks(),
                root,
                defaults,
                keep,
                drafts: Mutex::default(),
            }),
        }
    }

    fn drafts(&self) -> MutexGuard<'_, HashMap<String, Draft>> {
        // Nothing panics while holding it; the map is sound either way.
        self.inner
            .drafts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Start making the worktrees of the unsent message `draft`, in the background. The same
    /// `wanted` again answers the same token; another replaces the first. `None` when nothing is
    /// prepared: the setting is off for one of the repositories, preparing failed, or too many
    /// messages have one.
    pub async fn prepare(
        &self,
        draft: &str,
        wanted: Vec<WorktreeRepository>,
    ) -> Result<Option<PreparedWorktreeId>, StoreError> {
        for one in &wanted {
            let settings = self
                .inner
                .store
                // The project file does not turn preparing on.
                .resolve_worktree_settings(
                    Some(one.repository_id),
                    ProjectWorktreeDefaults::default(),
                    &self.inner.defaults,
                )
                .await?
                .settings;
            if !settings.prepare_while_typing {
                self.discard(draft);
                return Ok(None);
            }
        }
        if wanted.is_empty() {
            self.discard(draft);
            return Ok(None);
        }
        let token = PreparedWorktreeId::new_v7();
        let stop = CancellationToken::new();
        {
            let mut drafts = self.drafts();
            if let Some(held) = drafts.get(draft)
                && held.wanted == wanted
            {
                return Ok((!matches!(held.state, State::Nothing)).then_some(held.token));
            }
            if !drafts.contains_key(draft) && drafts.len() >= MAX_DRAFTS {
                return Ok(None);
            }
            let replaced = drafts.insert(
                draft.to_owned(),
                Draft {
                    token,
                    wanted: wanted.clone(),
                    stop: stop.clone(),
                    state: State::Making,
                },
            );
            if let Some(replaced) = replaced {
                self.drop_draft(replaced);
            }
        }
        let (all, draft) = (self.clone(), draft.to_owned());
        tokio::spawn(async move { all.run(&draft, token, wanted, stop).await });
        Ok(Some(token))
    }

    /// Delete what the unsent message `draft` has, if anything.
    pub fn discard(&self, draft: &str) {
        let held = self.drafts().remove(draft);
        if let Some(held) = held {
            self.drop_draft(held);
        }
    }

    /// The worktrees behind `token`, for its message's turn. Empty when they are not ready (they
    /// are then deleted) or gone. Give back what is left with [`Self::finish`].
    #[must_use]
    pub fn take(&self, token: PreparedWorktreeId) -> Vec<PreparedRepo> {
        let held = {
            let mut drafts = self.drafts();
            let draft = drafts
                .iter()
                .find(|(_, held)| held.token == token)
                .map(|(draft, _)| draft.clone());
            draft.and_then(|draft| drafts.remove(&draft))
        };
        let Some(held) = held else {
            tracing::info!(%token, "the worktree prepared for a message is gone");
            return Vec::new();
        };
        held.stop.cancel();
        match held.state {
            State::Ready(ready) => ready,
            State::Making | State::Nothing => {
                tracing::info!(%token, "the worktree prepared for a message was not ready");
                Vec::new()
            }
        }
    }

    /// The turn is done with what [`Self::take`] gave it: delete, in the background, those it did
    /// not take over.
    pub fn finish(&self, taken: Vec<PreparedRepo>) {
        if taken.is_empty() {
            return;
        }
        let all = self.clone();
        tokio::spawn(async move { all.delete(taken).await });
    }

    /// Delete what an earlier otd left behind. Call it at the start, before anything is prepared;
    /// the rows are read now and the folders deleted in the background.
    pub async fn clear_leftovers(&self) -> Result<(), StoreError> {
        let rows = self.inner.store.prepared_worktrees().await?;
        let all = self.clone();
        tokio::spawn(async move {
            for row in rows {
                all.delete_row(&row).await;
            }
        });
        Ok(())
    }

    /// A draft no longer in the map: its task deletes what it is making, and what is ready goes now.
    fn drop_draft(&self, held: Draft) {
        held.stop.cancel();
        if let State::Ready(ready) = held.state {
            self.finish(ready);
        }
    }

    /// Make the worktrees, then wait for the message until the time is up.
    async fn run(
        &self,
        draft: &str,
        token: PreparedWorktreeId,
        wanted: Vec<WorktreeRepository>,
        stop: CancellationToken,
    ) {
        let end = tokio::time::Instant::now() + self.inner.keep;
        let mut made = Vec::new();
        let result = self.make(token, wanted, &mut made, &stop).await;
        let state = match result {
            Ok(()) => State::Ready(std::mem::take(&mut made)),
            Err(why) => {
                if !stop.is_cancelled() {
                    tracing::info!(%why, "no worktree was prepared");
                }
                State::Nothing
            }
        };
        self.delete(made).await;
        let unclaimed = {
            let mut drafts = self.drafts();
            match drafts.get_mut(draft).filter(|held| held.token == token) {
                Some(held) => {
                    held.state = state;
                    None
                }
                None => Some(state),
            }
        };
        if let Some(state) = unclaimed {
            if let State::Ready(ready) = state {
                self.delete(ready).await;
            }
            return;
        }
        tokio::select! {
            () = tokio::time::sleep_until(end) => {}
            () = stop.cancelled() => return,
        }
        let held = {
            let mut drafts = self.drafts();
            match drafts.get(draft) {
                Some(held) if held.token == token => drafts.remove(draft),
                _ => None,
            }
        };
        if let Some(held) = held {
            tracing::info!(%token, "deleting a prepared worktree whose message was not sent");
            self.drop_draft(held);
        }
    }

    /// Make each repository's worktree, adding it to `made`. On an error the caller deletes those.
    async fn make(
        &self,
        token: PreparedWorktreeId,
        wanted: Vec<WorktreeRepository>,
        made: &mut Vec<PreparedRepo>,
        stop: &CancellationToken,
    ) -> Result<(), WorktreeError> {
        let inner = &*self.inner;
        let selected = select(&inner.store, &inner.git, wanted, stop).await?;
        let Some(first) = selected.first() else {
            return Err(WorktreeError::Failed("no repository".to_owned()));
        };
        // Beside where the turn puts them, so taking over is a rename.
        let root = if selected.len() > 1 {
            thread_root(
                &inner.store,
                first.repository.id,
                &inner.root,
                &inner.defaults,
            )
            .await?
        } else {
            inner.root.clone()
        };
        let folder = root.join(FOLDER).join(token.to_string());
        let branch = format!("{BRANCH_PREFIX}{token}");
        for (one, name) in selected.iter().zip(repo_folders(&selected)) {
            made.push(self.make_one(one, &folder, &name, &branch, stop).await?);
        }
        Ok(())
    }

    async fn make_one(
        &self,
        one: &Selected,
        folder: &Path,
        name: &str,
        branch: &str,
        stop: &CancellationToken,
    ) -> Result<PreparedRepo, WorktreeError> {
        let Inner {
            store,
            git,
            defaults,
            ..
        } = &*self.inner;
        let (repository, primary) = (&one.repository, one.primary.as_path());
        let not = |why: &str| Err(WorktreeError::Failed(format!("{}: {why}", repository.name)));
        let approved = store
            .worktree_command_approved_hash(repository.id, WorktreeCommandKind::Create)
            .await?;
        if let Decision::Approved { .. } = decide(
            &read_config(primary),
            CommandKind::Create,
            approved.as_deref(),
        ) {
            return not("its own create command makes its worktrees");
        }
        if has_own_filters(git, primary, stop).await? {
            return not("its git configuration names a filter program");
        }
        let settings = store
            .resolve_worktree_settings(
                Some(repository.id),
                read_worktree_defaults(primary),
                defaults,
            )
            .await?
            .settings;
        let recipe = Recipe::new(repository, primary, one.base.as_deref(), &settings);
        let base = resolve_base(
            git,
            repository,
            primary,
            one.base.as_deref(),
            settings.start_from_remote,
            stop,
        )
        .await?;
        let path = folder.join(name);
        let row = PreparedWorktreeRow {
            path: path.to_string_lossy().into_owned(),
            primary_path: primary.to_string_lossy().into_owned(),
            branch: branch.to_owned(),
        };
        store.add_prepared_worktree(&row).await?;
        let result = async {
            let _locked = lock_repository(primary, stop).await?;
            let added = prepare(
                git,
                Placement {
                    primary,
                    root: folder,
                    folder: name,
                    existing: None,
                    branch,
                    base: &base,
                    sparse: sparse_of(&settings),
                    fast_clone: settings.fast_clone.then_some(repository.id),
                },
                stop,
            )
            .await?;
            let commit = head(git, &path, stop).await?;
            Ok::<_, WorktreeError>((added.notices, commit))
        }
        .await;
        match result {
            Ok((notices, commit)) => {
                tracing::info!(path = %path.display(), "prepared a worktree for a message being typed");
                Ok(PreparedRepo {
                    repository_id: repository.id,
                    path,
                    branch: branch.to_owned(),
                    recipe,
                    base,
                    commit,
                    notices,
                })
            }
            Err(err) => {
                self.delete_row(&row).await;
                Err(err)
            }
        }
    }

    async fn delete(&self, made: Vec<PreparedRepo>) {
        for one in made {
            self.delete_row(&PreparedWorktreeRow {
                path: one.path.to_string_lossy().into_owned(),
                primary_path: one.recipe.primary.to_string_lossy().into_owned(),
                branch: one.branch,
            })
            .await;
        }
    }

    /// Delete one worktree, its branch, its folder and its row. One that cannot be deleted keeps
    /// its row, so the next start tries again. One taken over is no longer at its path, and
    /// neither is its branch.
    async fn delete_row(&self, row: &PreparedWorktreeRow) {
        let path = Path::new(&row.path);
        let primary = Path::new(&row.primary_path);
        if let Err(err) = discard_prepared(&self.inner.git, primary, path, &row.branch).await {
            tracing::warn!(%err, path = %row.path, "could not delete a prepared worktree");
            return;
        }
        // The token's folder, then `.prepared`: only when nothing else is in them.
        for folder in path.ancestors().skip(1).take(2) {
            let _ = std::fs::remove_dir(folder);
        }
        if let Err(err) = self.inner.store.forget_prepared_worktree(&row.path).await {
            tracing::warn!(%err, path = %row.path, "could not forget a prepared worktree");
        }
    }
}
