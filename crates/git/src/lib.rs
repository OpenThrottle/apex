//! Running git and creating worktrees: a leaf crate (no internal dependencies) shared by the OT
//! Loop and by chat turns that run in a new worktree. Always a typed argv, never a shell.

mod git;
mod inspect;
mod worktree;

pub use git::{Git, GitError, GitOutput};
pub use inspect::{has_unpushed, is_ancestor, is_dirty, remote_tracking_copies};
pub use worktree::{
    Placement, base_ref, branch_of, delete_branch, prepare, remove_worktree, resolves, slug,
    valid_branch,
};
