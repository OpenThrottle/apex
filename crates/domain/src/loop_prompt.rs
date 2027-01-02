//! What the loop's task prompt says that another crate has to recognise.

/// The first line of every task prompt a plan run sends its agent. The loop writes it, and the
/// session import knows a plan run's own session by it.
pub const LOOP_PROMPT_OPENING: &str =
    "You are working one task from a plan, inside a git worktree at the repository root.";
