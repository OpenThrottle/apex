use super::*;
use crate::chat_prefs::ChatPrefs;
use crate::composer::Event;
use crate::composer::tests::ready;

fn screen() -> ComposerScreen {
    let (mut screen, _) = ready(ChatPrefs::default());
    screen.update(Event::Opened {
        chat_id: None,
        chat: None,
        plan_id: None,
    });
    screen
}

fn thread(prompts: &[&str], has_earlier: bool) -> RecallSource {
    RecallSource::Thread {
        prompts: prompts.iter().map(|p| (*p).to_owned()).collect(),
        has_earlier,
    }
}

fn step(screen: &mut ComposerScreen, older: bool, source: &RecallSource) -> Vec<Effect> {
    screen.update(Event::Recall {
        older,
        source: source.clone(),
    })
}

#[test]
fn up_goes_back_and_down_returns_to_an_empty_composer() {
    let mut screen = screen();
    let source = thread(&["last", "before"], false);
    step(&mut screen, true, &source);
    assert_eq!(screen.draft, "last");
    step(&mut screen, true, &source);
    assert_eq!(screen.draft, "before");
    // Nothing older: it stays.
    step(&mut screen, true, &source);
    assert_eq!(screen.draft, "before");
    step(&mut screen, false, &source);
    assert_eq!(screen.draft, "last");
    step(&mut screen, false, &source);
    assert_eq!(screen.draft, "");
    assert_eq!(screen.recalled_view().map(|v| v.text), Some(String::new()));
    step(&mut screen, false, &source);
    assert_eq!(screen.draft, "");
}

#[test]
fn a_typed_or_edited_draft_is_left_alone() {
    let mut screen = screen();
    let source = thread(&["last", "before"], false);
    screen.update(Event::DraftChanged("typed".to_owned()));
    step(&mut screen, true, &source);
    step(&mut screen, false, &source);
    assert_eq!(screen.draft, "typed");

    screen.update(Event::DraftChanged(String::new()));
    step(&mut screen, true, &source);
    screen.update(Event::DraftChanged("last!".to_owned()));
    // Changing it back does not resume the cycle.
    screen.update(Event::DraftChanged("last".to_owned()));
    step(&mut screen, true, &source);
    step(&mut screen, false, &source);
    assert_eq!(screen.draft, "last");
    assert_eq!(screen.recalled_view(), None);
}

#[test]
fn past_the_loaded_turns_it_waits_for_earlier_ones() {
    let mut screen = screen();
    step(&mut screen, true, &thread(&["last"], true));
    step(&mut screen, true, &thread(&["last"], true));
    assert!(screen.recall_wants_earlier());
    assert_eq!(screen.draft, "last");
    screen.update(Event::RecallResumed {
        source: thread(&["last", "oldest"], false),
    });
    assert!(!screen.recall_wants_earlier());
    assert_eq!(screen.draft, "oldest");
}

#[test]
fn a_new_thread_reads_the_recent_prompts_and_skips_repeats() {
    let mut screen = screen();
    assert_eq!(
        step(&mut screen, true, &RecallSource::Recent),
        [Effect::LoadRecentPrompts]
    );
    screen.update(Event::RecentPromptsLoaded(Ok(vec![
        "again".to_owned(),
        "again".to_owned(),
        "first".to_owned(),
    ])));
    assert_eq!(screen.draft, "again");
    step(&mut screen, true, &RecallSource::Recent);
    assert_eq!(screen.draft, "first");
}

#[test]
fn a_recalled_prompt_opens_no_menu() {
    let mut screen = screen();
    step(&mut screen, true, &thread(&["/review"], false));
    assert!(screen.cycling());
    assert!(screen.view(false).slash_commands.is_empty());
}
