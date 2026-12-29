use ot_client::domain::RepositoryId;

use super::*;
use crate::composer::Event;
use crate::composer::tests::picker;

fn step(screen: &mut ComposerScreen, event: Event) -> Vec<Effect> {
    let mut effects = screen.update(event);
    effects.extend(screen.sync_prepared());
    effects.retain(|e| {
        matches!(
            e,
            Effect::PrepareDebounce { .. }
                | Effect::PrepareWorktree { .. }
                | Effect::SendChat { .. }
        )
    });
    effects
}

fn typed(screen: &mut ComposerScreen, text: &str) -> u64 {
    let effects = step(screen, Event::DraftChanged(text.to_owned()));
    let [Effect::PrepareDebounce { token, .. }] = effects.as_slice() else {
        panic!("no pause: {effects:?}");
    };
    *token
}

fn asked(effects: &[Effect]) -> (String, Option<RepositoryId>) {
    let [
        Effect::PrepareWorktree {
            draft, worktree, ..
        },
    ] = effects
    else {
        panic!("not asked: {effects:?}");
    };
    (draft.clone(), worktree.as_ref().map(|w| w.repository_id))
}

fn answered(draft: &str, token: PreparedWorktreeId) -> Event {
    Event::WorktreePrepared {
        draft: draft.to_owned(),
        token: Some(token),
        environment: None,
    }
}

fn sent_token(effects: &[Effect]) -> Option<PreparedWorktreeId> {
    effects.iter().find_map(|e| match e {
        Effect::SendChat { settings, .. } => settings.worktree.as_ref()?.prepared,
        _ => None,
    })
}

/// A new thread with a new worktree of alpha chosen; zeta is the other repository.
fn choosing() -> (ComposerScreen, RepositoryId, RepositoryId) {
    let (mut screen, _) = picker();
    let id = |name: &str| {
        screen
            .repositories
            .iter()
            .find(|r| r.name == name)
            .map(|r| r.id)
            .expect("repository")
    };
    let (alpha, zeta) = (id("alpha"), id("zeta"));
    assert_eq!(
        step(&mut screen, Event::WorktreeRepositoryToggled(alpha)),
        [],
        "nothing is typed yet"
    );
    (screen, alpha, zeta)
}

#[test]
fn a_pause_in_typing_asks_once_and_the_send_carries_the_token() {
    let (mut screen, alpha, _) = choosing();
    let first = typed(&mut screen, "fix");
    let second = typed(&mut screen, "fix the");
    let due = |token| Event::PrepareDebounceElapsed { token };
    assert_eq!(step(&mut screen, due(first)), [], "typing went on");
    let (draft, repository) = asked(&step(&mut screen, due(second)));
    assert_eq!(repository, Some(alpha));

    let token = PreparedWorktreeId::new_v7();
    assert_eq!(step(&mut screen, answered(&draft, token)), []);
    // The next pause asks for the same message again: the one held may have run out.
    let pause = typed(&mut screen, "fix the parser");
    let (again, _) = asked(&step(&mut screen, due(pause)));
    assert_eq!(again, draft);
    step(&mut screen, answered(&draft, token));

    let effects = step(&mut screen, Event::SendTapped);
    assert_eq!(sent_token(&effects), Some(token));
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::PrepareWorktree { .. })),
        "what is sent is not given back: {effects:?}"
    );
}

#[test]
fn without_a_new_worktree_nothing_is_asked() {
    let (mut screen, _) = picker();
    assert_eq!(step(&mut screen, Event::DraftChanged("fix".to_owned())), []);
}

#[test]
fn another_choice_gives_the_worktree_back_and_asks_for_the_new_one() {
    let (mut screen, alpha, zeta) = choosing();
    let pause = typed(&mut screen, "fix");
    let (draft, _) = asked(&step(
        &mut screen,
        Event::PrepareDebounceElapsed { token: pause },
    ));
    step(&mut screen, answered(&draft, PreparedWorktreeId::new_v7()));

    step(&mut screen, Event::WorktreeRepositoryToggled(zeta));
    // Adding zeta gave the first back; now only zeta is left.
    let effects = step(&mut screen, Event::WorktreeRepositoryToggled(alpha));
    let [Effect::PrepareDebounce { token, .. }] = effects.as_slice() else {
        panic!("no pause: {effects:?}");
    };
    let (next, repository) = asked(&step(
        &mut screen,
        Event::PrepareDebounceElapsed { token: *token },
    ));
    assert_eq!(repository, Some(zeta));
    assert_ne!(next, draft);
}

#[test]
fn a_change_gives_back_what_is_held() {
    let (mut screen, alpha, _) = choosing();
    let pause = typed(&mut screen, "fix");
    let (draft, _) = asked(&step(
        &mut screen,
        Event::PrepareDebounceElapsed { token: pause },
    ));
    step(&mut screen, answered(&draft, PreparedWorktreeId::new_v7()));
    let back = step(&mut screen, Event::WorktreeRepositoryToggled(alpha));
    assert_eq!(asked(&back), (draft, None), "no worktree any more");
    let effects = step(&mut screen, Event::SendTapped);
    assert_eq!(sent_token(&effects), None);
}

#[test]
fn an_answer_after_the_send_is_given_back() {
    let (mut screen, _, _) = choosing();
    let pause = typed(&mut screen, "fix");
    let (draft, _) = asked(&step(
        &mut screen,
        Event::PrepareDebounceElapsed { token: pause },
    ));
    let effects = step(&mut screen, Event::SendTapped);
    assert_eq!(sent_token(&effects), None, "not answered yet");
    let late = step(&mut screen, answered(&draft, PreparedWorktreeId::new_v7()));
    assert_eq!(asked(&late), (draft, None));
}

#[test]
fn a_choice_changed_while_asking_is_asked_for_next() {
    let (mut screen, alpha, zeta) = choosing();
    let pause = typed(&mut screen, "fix");
    let (draft, _) = asked(&step(
        &mut screen,
        Event::PrepareDebounceElapsed { token: pause },
    ));
    step(&mut screen, Event::WorktreeRepositoryToggled(zeta));
    let effects = step(&mut screen, Event::WorktreeRepositoryToggled(alpha));
    let [Effect::PrepareDebounce { token, .. }] = effects.as_slice() else {
        panic!("no pause: {effects:?}");
    };
    let due = Event::PrepareDebounceElapsed { token: *token };
    assert_eq!(step(&mut screen, due), [], "one at a time");
    let effects = step(&mut screen, answered(&draft, PreparedWorktreeId::new_v7()));
    let [
        Effect::PrepareWorktree {
            draft: old,
            worktree: None,
            ..
        },
        Effect::PrepareWorktree {
            draft: new,
            worktree: Some(worktree),
            ..
        },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}");
    };
    assert_eq!((old, worktree.repository_id), (&draft, zeta));
    assert_ne!(new, old);
}
