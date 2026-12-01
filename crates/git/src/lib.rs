//! Running git and creating worktrees: a leaf crate (no internal dependencies) shared by the OT
//! Loop and by chat turns that run in a new worktree. Always a typed argv, never a shell.

mod git;
mod worktree;

pub use git::{Git, GitError, GitOutput};
pub use worktree::{Placement, base_ref, branch_of, prepare, resolves, slug, valid_branch};
