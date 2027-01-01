use ot_client::domain::{RepositoryId, RepositoryPullRequest, RepositoryPullRequestState};

use super::super::tests::ready;
use super::super::{ComposerScreen, Event, FileMentionView, MentionKey, MentionSection};
use crate::client::{ClientFailure, FailureKind};
use crate::context_chips::ContextChipKind;
use crate::effect::Effect;

fn pull(number: u64, title: &str, state: RepositoryPullRequestState) -> RepositoryPullRequest {
    RepositoryPullRequest {
        number,
        title: title.to_owned(),
        state,
        author: None,
        branch: format!("b-{number}"),
        url: format!("https://github.com/OpenThrottle/apex/pull/{number}"),
        created_at: Some(format!("2026-12-{number:02}")),
        from_fork: Some(false),
        ..RepositoryPullRequest::default()
    }
}

fn open_pulls() -> Vec<RepositoryPullRequest> {
    use RepositoryPullRequestState::Open;
    vec![
        pull(12, "Fix the crash on launch", Open),
        pull(14, "Add dark mode", Open),
    ]
}

/// A screen with a folder picked, and its repository.
fn screen() -> (ComposerScreen, RepositoryId) {
    let (mut screen, checkouts) = ready(Default::default());
    screen.update(Event::TargetToggled(checkouts[0].id));
    (screen, checkouts[0].repository_id)
}

fn found(
    screen: &mut ComposerScreen,
    repository_id: RepositoryId,
    query: &str,
    list: Vec<RepositoryPullRequest>,
) {
    screen.update(Event::PullRequestsFound {
        repository_id,
        query: query.to_owned(),
        result: Ok(list),
    });
}

fn labels(rows: &[FileMentionView]) -> Vec<&str> {
    rows.iter().map(|row| row.label.as_str()).collect()
}

/// Type `draft` and let the debounce run out, returning what is asked.
fn typed(screen: &mut ComposerScreen, draft: &str) -> Vec<Effect> {
    let effects = screen.update(Event::DraftChanged(draft.to_owned()));
    let mut all = effects.clone();
    for effect in effects {
        if let Effect::PullRequestDebounce { token, .. } = effect {
            all.extend(screen.update(Event::PullRequestDebounceElapsed { token }));
        }
    }
    all
}

#[test]
fn a_hash_lists_the_open_pull_requests_newest_first() {
    let (mut screen, repository) = screen();
    let effects = typed(&mut screen, "#");
    assert!(
        effects.contains(&Effect::LoadPullRequests {
            repository_id: repository,
            query: String::new()
        }),
        "{effects:?}"
    );
    assert_eq!(
        screen.view(false).mention_hint.as_deref(),
        Some("Loading pull requests…")
    );
    found(&mut screen, repository, "", open_pulls());
    let view = screen.view(false);
    assert_eq!(
        labels(&view.file_mentions),
        ["#14 Add dark mode", "#12 Fix the crash on launch"]
    );
    assert_eq!(view.file_mentions[0].section, MentionSection::PullRequests);
    assert_eq!(view.popover_anchor, Some(0));
    assert_eq!(view.mention_hint, None);
}

#[test]
fn a_number_or_part_of_a_title_finds_one_and_a_pick_is_a_chip() {
    let (mut screen, repository) = screen();
    typed(&mut screen, "#");
    found(&mut screen, repository, "", open_pulls());
    typed(&mut screen, "look at #12");
    assert_eq!(
        labels(&screen.view(false).file_mentions),
        ["#12 Fix the crash on launch"]
    );
    let effects = typed(&mut screen, "look at #the crash");
    assert!(
        effects.contains(&Effect::LoadPullRequests {
            repository_id: repository,
            query: "the crash".to_owned()
        }),
        "{effects:?}"
    );
    // The forge adds a merged one the open list lacked.
    let merged = pull(3, "Guard the crash", RepositoryPullRequestState::Merged);
    found(&mut screen, repository, "the crash", vec![merged]);
    let view = screen.view(false);
    assert_eq!(
        labels(&view.file_mentions),
        ["#12 Fix the crash on launch", "#3 Guard the crash"]
    );
    assert_eq!(view.file_mentions[1].detail, "Merged");

    screen.update(Event::MentionKey(MentionKey::Accept));
    let view = screen.view(false);
    assert_eq!(view.draft, "look at [PR 1] ");
    assert!(view.file_mentions.is_empty());
    assert_eq!(view.context_chips.len(), 1);
    assert_eq!(view.context_chips[0].kind, ContextChipKind::PullRequest);
    assert_eq!(view.context_chips[0].title, "#12 Fix the crash on launch");
    let prompt = screen.send_prompt();
    for part in [
        "number: 12",
        "title: Fix the crash on launch",
        "branch: b-12",
        "URL: https://github.com/OpenThrottle/apex/pull/12",
    ] {
        assert!(prompt.contains(part), "{prompt}");
    }
}

#[test]
fn a_heading_or_code_opens_nothing() {
    let (mut screen, _) = screen();
    for draft in ["# Heading", "## Heading", "`#12", "```\n#12", "C#"] {
        let effects = typed(&mut screen, draft);
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::LoadPullRequests { .. })),
            "{draft}: {effects:?}"
        );
        let view = screen.view(false);
        assert!(
            view.file_mentions.is_empty() && view.mention_hint.is_none(),
            "{draft}"
        );
    }
}

#[test]
fn a_forge_that_cannot_be_asked_says_how_to_fix_it() {
    let (mut screen, repository) = screen();
    typed(&mut screen, "#");
    screen.update(Event::PullRequestsFound {
        repository_id: repository,
        query: String::new(),
        result: Err(ClientFailure::new(
            FailureKind::Invalid,
            "invalid input: GitHub is not signed in: run `gh auth login`",
        )),
    });
    let view = screen.view(false);
    assert!(view.file_mentions.is_empty());
    assert_eq!(
        view.mention_hint.as_deref(),
        Some("GitHub is not signed in: run `gh auth login`")
    );
    // Prose after a `#` drops it.
    typed(&mut screen, "#1st of all");
    assert_eq!(screen.view(false).mention_hint, None);
}

#[test]
fn a_pasted_url_is_the_same_chip_once_the_forge_answers() {
    let (mut screen, repository) = screen();
    typed(&mut screen, "see  now");
    let url = "https://github.com/OpenThrottle/apex/pull/12";
    let effects = screen.update(Event::PullRequestPasted {
        url: url.to_owned(),
        selection_start: 4,
        selection_end: 4,
    });
    assert!(effects.contains(&Effect::LoadPullRequests {
        repository_id: repository,
        query: "#12".to_owned()
    }));
    let view = screen.view(false);
    assert_eq!(view.draft, "see [PR 1] now");
    assert_eq!(view.context_chips[0].title, "Pull request #12");
    found(&mut screen, repository, "#12", open_pulls());
    let view = screen.view(false);
    assert_eq!(view.context_chips[0].title, "#12 Fix the crash on launch");
    assert!(screen.send_prompt().contains("branch: b-12"));
}
