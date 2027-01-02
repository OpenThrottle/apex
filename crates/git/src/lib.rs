//! Running git and creating worktrees, shared by the OT Loop and by chat turns that run in a new
//! worktree; and reading a repository's committed `.openthrottle/` files. Its only internal
//! dependency is `ot-domain`. Git itself always runs as a typed argv, never through a shell; only a
//! repository's own approved worktree commands (`custom_worktree`) run through `sh -c`.

pub mod browser_config;
mod clone;
mod commit;
pub mod commit_conventions;
mod commit_msg_hook;
mod config_object;
pub mod custom_worktree;
mod diff;
mod fast_clone;
mod files;
mod git;
mod git_span;
mod inspect;
mod log;
pub mod loop_config;
mod prepared;
pub mod project_config;
pub mod project_icon;
mod pull;
mod push;
mod push_hooks;
mod repository_lock;
#[cfg(test)]
mod schema_tests;
mod snapshot;
mod sparse;
mod status;
#[cfg(test)]
mod testing;
mod worktree;

pub use clone::{CloneError, CloneProgress, clone, is_ssh_access_failure, parse_progress};
pub use commit::{CommitOutcome, CommitRequest, commit};
pub use commit_msg_hook::{HookCheck, check_commit_msg};
pub use diff::{
    Diff, DiffBase, DiffLine, FileDiff, Hunk, LineKind, MAX_DIFF_LINES, MAX_UNTRACKED_BYTES, diff,
    diff_commit, diff_commit_ignoring, diff_ignoring,
};
pub use fast_clone::{WORKTREE_CACHE_UNUSED, unused_worktree_caches};
pub use files::{FileList, ignored_paths, list_files};
pub use git::{Git, GitError, GitOutput};
pub use git_span::GitSpan;
pub use inspect::{
    current_branch, default_branch, has_unpushed, is_ancestor, is_dirty, main_checkout, origin_url,
    remote_tracking_copies, submodule_paths, toplevel,
};
pub use log::{CommitScope, LoggedCommit, branch_commits, commits, commits_naming};
pub use prepared::{discard_prepared, has_own_filters, take_over_prepared};
pub use pull::{
    Fetched, PullError, PullSkip, Pulled, Upstream, check_pull, fast_forward, fetch_for_pull,
};
pub use push::{PushError, PushOutcome, push_upstream, push_upstream_detecting_rejection};
pub use push_hooks::push_hooks;
pub use repository_lock::{RepositoryGuard, lock_repository};
pub use snapshot::{
    DroppedCommits, MARKER as SNAPSHOT_MARKER, Snapshot, capture_tree, delete_refs,
    delete_snapshot_refs, dropped_commits, files_changed, list_refs, prune_snapshots,
    read_snapshot, ref_exists, restore, snapshot,
};
pub use sparse::{
    NewWorktree, Sparse, add_worktree, init_submodules, is_sparse, sparse_patterns, stage_all,
};
pub use status::{ChangeKind, Status, StatusEntry, status};
pub use worktree::{
    ListedWorktree, Placement, Prepared, base_ref, base_ref_noting, branch_name_fits, branch_of,
    delete_branch, head, list_worktrees, parse_worktree_list, prepare, remote_default_branch,
    remove_worktree, resolves, slug, valid_branch, worktree_turn,
};
