//! Running git and creating worktrees: a leaf crate (no internal dependencies) shared by the OT
//! Loop and by chat turns that run in a new worktree. Always a typed argv, never a shell.

mod clone;
mod git;
mod inspect;
mod push;
mod worktree;

pub use clone::{CloneError, CloneProgress, clone, is_ssh_access_failure, parse_progress};
pub use git::{Git, GitError, GitOutput};
pub use inspect::{
    current_branch, default_branch, has_unpushed, is_ancestor, is_dirty, main_checkout, origin_url,
    remote_tracking_copies, toplevel,
};
pub use push::{PushError, push_upstream};
pub use worktree::{
    Placement, base_ref, branch_of, delete_branch, prepare, remove_worktree, resolves, slug,
    valid_branch,
};
