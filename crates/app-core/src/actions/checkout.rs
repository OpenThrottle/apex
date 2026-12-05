//! Which checkout an action runs in: the thread's worktree when it works in one, else the
//! repository's main checkout.

use ot_client::domain::{Checkout, CheckoutId, CheckoutKind, RepositoryId};

/// The checkout of `repository_id` a run goes to. `targets` are the thread's checkouts, the
/// working directory first (empty without a thread); `checkouts` is every registered checkout.
///
/// A thread's own worktree of the repository comes first, the first one when it has several. With
/// none, the repository's primary checkout, and failing that its first checkout. `None` when the
/// repository has no checkout registered.
#[must_use]
pub fn resolve_checkout(
    repository_id: RepositoryId,
    targets: &[CheckoutId],
    checkouts: &[Checkout],
) -> Option<CheckoutId> {
    let mine = || {
        checkouts
            .iter()
            .filter(|c| c.repository_id == repository_id)
    };
    let worktree = targets
        .iter()
        .find_map(|id| mine().find(|c| c.id == *id && c.kind == CheckoutKind::Worktree));
    worktree
        .or_else(|| mine().find(|c| c.kind == CheckoutKind::Primary))
        .or_else(|| mine().next())
        .map(|c| c.id)
}

#[cfg(test)]
mod tests {
    use ot_client::domain::UnixMillis;

    use super::*;

    fn checkout(repository_id: RepositoryId, kind: CheckoutKind) -> Checkout {
        Checkout {
            id: CheckoutId::new_v7(),
            repository_id,
            kind,
            path: "/work".to_owned(),
            branch: None,
            display_name: "work".to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy: false,
            missing_since: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }
    }

    #[test]
    fn a_threads_worktree_wins_over_the_main_checkout() {
        let repo = RepositoryId::new_v7();
        let main = checkout(repo, CheckoutKind::Primary);
        let tree = checkout(repo, CheckoutKind::Worktree);
        let other = checkout(RepositoryId::new_v7(), CheckoutKind::Worktree);
        let all = vec![main.clone(), tree.clone(), other.clone()];
        assert_eq!(resolve_checkout(repo, &[tree.id], &all), Some(tree.id));
        // The thread's primary checkout, another repository's worktree, or nothing: the main one.
        assert_eq!(resolve_checkout(repo, &[main.id], &all), Some(main.id));
        assert_eq!(resolve_checkout(repo, &[other.id], &all), Some(main.id));
        assert_eq!(resolve_checkout(repo, &[], &all), Some(main.id));
        assert_eq!(resolve_checkout(RepositoryId::new_v7(), &[], &all), None);
    }

    #[test]
    fn a_repository_with_only_worktrees_falls_back_to_the_first() {
        let repo = RepositoryId::new_v7();
        let first = checkout(repo, CheckoutKind::Worktree);
        let second = checkout(repo, CheckoutKind::Worktree);
        let all = vec![first.clone(), second.clone()];
        assert_eq!(resolve_checkout(repo, &[], &all), Some(first.id));
        assert_eq!(resolve_checkout(repo, &[second.id], &all), Some(second.id));
    }
}
