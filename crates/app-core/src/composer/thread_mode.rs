//! Where a new thread starts before the user says (plan 01a2bf50): the default thread mode of its
//! repository puts a new worktree in the picker. The user's own choice wins, is kept per draft
//! and is saved with it, so neither another repository nor a restart overwrites it.

use ot_client::domain::{CheckoutKind, RepositoryId, SettingSource, ThreadMode};

use super::{ComposerScreen, TargetDefault};

impl ComposerScreen {
    /// The user's worktree choice for the new thread on show.
    pub(super) fn worktree_pick(&self) -> Option<&Vec<RepositoryId>> {
        self.chat_id
            .is_none()
            .then(|| self.worktree_picks.get(&self.new_slot()))
            .flatten()
    }

    /// Set or forget that choice.
    pub(super) fn set_worktree_pick(&mut self, pick: Option<Vec<RepositoryId>>) {
        if self.chat_id.is_some() {
            return;
        }
        let slot = self.new_slot();
        match pick {
            Some(pick) => self.worktree_picks.insert(slot, pick),
            None => self.worktree_picks.remove(&slot),
        };
        self.sync_worktree();
    }

    /// The user changed the worktree picker: what it holds now is their choice.
    pub(super) fn worktree_picked(&mut self) {
        self.set_worktree_pick(Some(self.worktree_repositories.clone()));
    }

    /// Set a new thread's worktree (plan 01a2bf50): what the user picked for it, else what the
    /// default thread mode of its repository says. A pick whose repositories can all no longer
    /// take a worktree counts for nothing until they can.
    pub(super) fn sync_worktree(&mut self) {
        self.worktree_from = None;
        if self.chat_id.is_some() {
            return;
        }
        if let Some(pick) = self.worktree_pick() {
            let usable: Vec<RepositoryId> = pick
                .iter()
                .copied()
                .filter(|id| !self.setup_loaded || !self.worktree_unavailable(*id))
                .collect();
            if pick.is_empty() || !usable.is_empty() {
                self.worktree_repositories = usable;
                return;
            }
        }
        match self.default_worktree() {
            Some((repositories, source)) => {
                self.worktree_repositories = repositories;
                self.worktree_from = Some(source);
            }
            None => self.worktree_repositories.clear(),
        }
    }

    /// The worktree a new thread starts in without the user choosing: one of the repositories it
    /// works in, when the first one's default thread mode says so. None when a plan or the user
    /// named an existing worktree or clone to work in, or a repository cannot take a worktree.
    fn default_worktree(&self) -> Option<(Vec<RepositoryId>, SettingSource)> {
        if !self.setup_loaded || self.targets_default == Some(TargetDefault::Plan) {
            return None;
        }
        let mut repositories: Vec<RepositoryId> = Vec::new();
        for id in &self.targets {
            let checkout = self.checkouts.iter().find(|c| c.id == *id)?;
            if self.targets_default.is_none() && checkout.kind != CheckoutKind::Primary {
                return None;
            }
            if !repositories.contains(&checkout.repository_id) {
                repositories.push(checkout.repository_id);
            }
        }
        let (mode, source) = self.thread_modes.resolve(&repositories);
        let can = |id: &RepositoryId| {
            !self.worktree_unavailable(*id) && self.usable_primary(*id).is_some()
        };
        (mode == ThreadMode::Worktree && !repositories.is_empty() && repositories.iter().all(can))
            .then_some((repositories, source))
    }

    /// Which default chose the worktree.
    pub(super) fn worktree_note(&self) -> Option<String> {
        match self.worktree_from? {
            SettingSource::Repository => Some("Default for this repository".to_owned()),
            SettingSource::Project => Some("Default for this project".to_owned()),
            SettingSource::Global => Some("Default for all repositories".to_owned()),
            SettingSource::ProjectFile => {
                Some(format!("Default from {}", crate::actions::shared::FILE))
            }
            SettingSource::Default => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::ComposerDraft;
    use ot_client::ComposerDraftTarget;
    use ot_client::domain::{Checkout, RepositoryThreadMode, ThreadModeDefaults};

    use super::super::Event;
    use super::super::tests::{id_of, picker};
    use super::*;
    use crate::chat_list::tests::chat;
    use crate::effect::Effect;

    const NEW: ComposerDraftTarget = ComposerDraftTarget::New { plan_id: None };

    fn open(screen: &mut ComposerScreen) {
        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: None,
        });
    }

    fn repository_of(checkouts: &[Checkout], name: &str) -> RepositoryId {
        let id = id_of(checkouts, name);
        checkouts
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.repository_id)
            .expect("a checkout")
    }

    /// A new thread among [`picker`]'s repositories, where the files of `names` say worktree.
    fn with_files(names: &[&str]) -> (ComposerScreen, Vec<Checkout>) {
        let (mut screen, checkouts) = picker();
        let files = names
            .iter()
            .map(|name| RepositoryThreadMode {
                repository_id: repository_of(&checkouts, name),
                mode: ThreadMode::Worktree,
                from_project: false,
            })
            .collect();
        screen.update(Event::ThreadModesLoaded(ThreadModeDefaults {
            files,
            ..ThreadModeDefaults::default()
        }));
        open(&mut screen);
        (screen, checkouts)
    }

    fn summary(screen: &ComposerScreen) -> String {
        screen.worktree_picker(None).summary
    }

    #[test]
    fn the_default_follows_the_repository_until_the_picker_is_touched() {
        let (mut screen, checkouts) = with_files(&["alpha", "old"]);
        let (alpha, zeta) = (
            repository_of(&checkouts, "alpha"),
            repository_of(&checkouts, "zeta"),
        );
        screen.seed_repository(Some(alpha));
        let picker = screen.worktree_picker(None);
        assert_eq!(picker.summary, "New worktree of alpha");
        assert_eq!(
            picker.note.as_deref(),
            Some("Default from .openthrottle/project.json")
        );
        screen.seed_repository(Some(zeta));
        assert_eq!(summary(&screen), "No worktree");
        // An archived repository cannot take one.
        screen.seed_repository(Some(repository_of(&checkouts, "old")));
        assert_eq!(summary(&screen), "No worktree");

        // Once the picker was touched, neither another repository nor another default changes it.
        let (mut touched, checkouts) = with_files(&["alpha", "zeta"]);
        touched.seed_repository(Some(repository_of(&checkouts, "alpha")));
        assert!(touched.worktree_picker(None).clear_label.is_some());
        touched.update(Event::NewWorktreeChanged(None));
        assert_eq!(summary(&touched), "No worktree");
        touched.seed_repository(Some(repository_of(&checkouts, "zeta")));
        touched.update(Event::ThreadModesLoaded(ThreadModeDefaults {
            global: Some(ThreadMode::Worktree),
            ..ThreadModeDefaults::default()
        }));
        assert_eq!(summary(&touched), "No worktree", "their choice stays");
    }

    #[test]
    fn the_first_of_several_repositories_decides_and_an_existing_worktree_is_left_alone() {
        let (mut screen, checkouts) = with_files(&["alpha"]);
        screen.update(Event::TargetToggled(id_of(&checkouts, "alpha")));
        screen.update(Event::TargetToggled(id_of(&checkouts, "zeta")));
        assert_eq!(summary(&screen), "New worktree of alpha +1");
        screen.update(Event::TargetMadeFirst(id_of(&checkouts, "zeta")));
        assert_eq!(summary(&screen), "No worktree");
        for name in ["alpha", "zeta", "a-wt"] {
            screen.update(Event::TargetToggled(id_of(&checkouts, name)));
        }
        assert_eq!(screen.targets, [id_of(&checkouts, "a-wt")]);
        assert_eq!(summary(&screen), "No worktree");
    }

    #[test]
    fn a_choice_comes_back_with_the_draft_after_a_restart_and_goes_with_the_send() {
        let (mut screen, checkouts) = with_files(&["alpha"]);
        let alpha = repository_of(&checkouts, "alpha");
        screen.sync_drafts(false);
        screen.update(Event::DraftLoaded {
            target: NEW,
            result: Ok(None),
        });
        screen.seed_repository(Some(alpha));
        assert_eq!(summary(&screen), "New worktree of alpha");
        assert_eq!(
            screen.sync_drafts(true),
            [],
            "a default is not a choice to save"
        );
        screen.update(Event::NewWorktreeChanged(None));
        let saved = screen.sync_drafts(true);
        let [Effect::SaveDraft { worktree, .. }] = saved.as_slice() else {
            panic!("expected a save, got {saved:?}");
        };
        assert_eq!(worktree, &Some(Vec::new()));

        let (mut screen, checkouts) = with_files(&["alpha"]);
        let alpha = repository_of(&checkouts, "alpha");
        screen.seed_repository(Some(alpha));
        screen.sync_drafts(false);
        assert_eq!(summary(&screen), "New worktree of alpha");
        screen.update(Event::DraftLoaded {
            target: NEW,
            result: Ok(Some(ComposerDraft {
                text: String::new(),
                items: Vec::new(),
                worktree: worktree.clone(),
            })),
        });
        assert_eq!(summary(&screen), "No worktree");
        // Another thread and back: still theirs.
        let other = chat("other", 1, false);
        screen.update(Event::Opened {
            chat_id: Some(other.id),
            chat: Some(other),
            plan_id: None,
        });
        open(&mut screen);
        assert_eq!(summary(&screen), "No worktree");

        screen.update(Event::DraftChanged("go".to_owned()));
        let effects = screen.update(Event::SendTapped);
        let token = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::SendChat { token, .. } => Some(*token),
                _ => None,
            })
            .expect("a send");
        let made = chat("made", 2, false);
        screen.update(Event::Sent { token, chat: made });
        open(&mut screen);
        assert_eq!(summary(&screen), "New worktree of alpha", "the next draft");
    }

    #[test]
    fn new_thread_on_another_repository_drops_a_worktree_picked_before() {
        let (mut screen, checkouts) = with_files(&[]);
        let alpha = repository_of(&checkouts, "alpha");
        screen.update(Event::WorktreeRepositoryToggled(alpha));
        assert_eq!(summary(&screen), "New worktree of alpha");
        assert_eq!(screen.worktree_picker(None).note, None);
        screen.seed_repository(Some(repository_of(&checkouts, "zeta")));
        assert_eq!(summary(&screen), "No worktree");
    }
}
