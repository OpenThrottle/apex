use ot_client::domain::{Attachment, AttachmentId, AttachmentMime, Chat, ChatId, UnixMillis};
use ot_client::{ComposerDraft, ComposerDraftEntry, ComposerDraftTarget, DraftContext};

use super::*;
use crate::chat_list::tests::chat;
use crate::chat_prefs::ChatPrefs;
use crate::composer::Event;

fn composer() -> ComposerScreen {
    let mut screen = ComposerScreen::new(ChatPrefs::default());
    screen.set_online(true);
    screen
}

fn open(screen: &mut ComposerScreen, chat_id: Option<ChatId>) -> Vec<Effect> {
    screen.update(Event::Opened {
        chat_id,
        chat: None,
        plan_id: None,
    });
    screen.sync_drafts(false)
}

fn type_text(screen: &mut ComposerScreen, text: &str) -> Vec<Effect> {
    screen.update(Event::DraftChanged(text.to_owned()));
    screen.sync_drafts(false)
}

fn answer(screen: &mut ComposerScreen, target: ComposerDraftTarget, draft: Option<ComposerDraft>) {
    screen.update(Event::DraftLoaded {
        target,
        result: Ok(draft),
    });
}

fn image() -> Attachment {
    Attachment {
        id: AttachmentId::new_v7(),
        mime: AttachmentMime::Png,
        byte_size: 9,
        file_name: "shot.png".to_owned(),
        created_at: UnixMillis(1),
        turn_id: None,
    }
}

fn saved(text: &str, attachment: Option<Attachment>) -> ComposerDraft {
    ComposerDraft {
        text: text.to_owned(),
        items: attachment
            .into_iter()
            .map(|a| ComposerDraftEntry {
                attachment: Some(a),
                context: None,
                markup: None,
            })
            .collect(),
        worktree: None,
    }
}

const NEW: ComposerDraftTarget = ComposerDraftTarget::New { plan_id: None };

fn saves(effects: &[Effect]) -> Vec<(ComposerDraftTarget, &str, usize)> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::SaveDraft {
                target,
                text,
                items,
                ..
            } => Some((*target, text.as_str(), items.len())),
            _ => None,
        })
        .collect()
}

fn timer(effects: &[Effect]) -> u64 {
    effects
        .iter()
        .find_map(|e| match e {
            Effect::DraftDebounce { token, .. } => Some(*token),
            _ => None,
        })
        .expect("a timer")
}

#[test]
fn opening_reads_the_draft_and_it_comes_back_with_its_attachment() {
    for chat_id in [None, Some(thread().id)] {
        let mut screen = composer();
        let target = chat_id.map_or(NEW, |chat_id| ComposerDraftTarget::Chat { chat_id });
        assert_eq!(open(&mut screen, chat_id), [Effect::LoadDraft { target }]);
        let attachment = image();
        answer(
            &mut screen,
            target,
            Some(saved("kept", Some(attachment.clone()))),
        );
        let view = screen.view(false);
        assert_eq!(view.draft, "kept");
        assert_eq!(view.attachments.len(), 1);
        assert_eq!(view.attachments[0].file_name, "shot.png");
        assert_eq!(view.attachments[0].image_key, attachment.id.to_string());
        assert_eq!(screen.sync_drafts(true), [], "nothing changed: no save");
    }
}

#[test]
fn a_change_is_saved_after_the_debounce_and_at_once_on_leaving() {
    let mut screen = composer();
    open(&mut screen, None);
    let token = timer(&type_text(&mut screen, "he"));
    assert_eq!(type_text(&mut screen, "hello"), [], "one timer at a time");
    let due = screen.update(Event::DraftDebounceElapsed { token });
    assert_eq!(saves(&due), [(NEW, "hello", 0)]);

    type_text(&mut screen, "hello there");
    assert_eq!(saves(&screen.sync_drafts(true)), [(NEW, "hello there", 0)]);

    type_text(&mut screen, "for the new thread");
    let chat_id = thread().id;
    let moved = open(&mut screen, Some(chat_id));
    assert_eq!(saves(&moved), [(NEW, "for the new thread", 0)]);

    type_text(&mut screen, "x");
    type_text(&mut screen, "");
    assert_eq!(
        saves(&screen.sync_drafts(true)),
        [],
        "never saved: nothing to delete"
    );
}

#[test]
fn sending_and_emptying_delete_the_saved_draft() {
    let mut screen = composer();
    let chat_id = thread().id;
    let target = ComposerDraftTarget::Chat { chat_id };
    open(&mut screen, Some(chat_id));
    type_text(&mut screen, "go");
    screen.sync_drafts(true);
    type_text(&mut screen, "");
    assert_eq!(saves(&screen.sync_drafts(true)), [(target, "", 0)]);

    type_text(&mut screen, "go");
    screen.sync_drafts(true);
    screen.sending = Some(7);
    screen.update(Event::Sent {
        token: 7,
        chat: thread(),
    });
    assert_eq!(saves(&screen.sync_drafts(false)), [(target, "", 0)]);
}

#[test]
fn a_draft_that_arrives_late_does_not_replace_what_was_typed() {
    let mut screen = composer();
    open(&mut screen, None);
    type_text(&mut screen, "typed first");
    let attachment = image();
    answer(&mut screen, NEW, Some(saved("old", Some(attachment))));
    let view = screen.view(false);
    assert_eq!(view.draft, "typed first");
    // The untouched chips still come back, and the merged draft is saved.
    assert_eq!(view.attachments.len(), 1);
    assert_eq!(saves(&screen.sync_drafts(true)), [(NEW, "typed first", 1)]);
}

#[test]
fn a_draft_sent_or_cleared_elsewhere_goes_when_the_thread_is_read_again() {
    let mut screen = composer();
    let chat_id = thread().id;
    let target = ComposerDraftTarget::Chat { chat_id };
    open(&mut screen, Some(chat_id));
    type_text(&mut screen, "from this window");
    open(&mut screen, None);
    open(&mut screen, Some(chat_id));
    assert_eq!(screen.view(false).draft, "from this window");
    answer(&mut screen, target, None);
    assert_eq!(screen.view(false).draft, "");
}

#[test]
fn a_page_chip_is_saved_and_restored() {
    let mut screen = composer();
    open(&mut screen, None);
    let page = DraftContext::Region {
        url: "https://example.com".to_owned(),
        x: 1,
        y: 2,
        width: 3,
        height: 4,
        note: "here".to_owned(),
    };
    answer(
        &mut screen,
        NEW,
        Some(ComposerDraft {
            text: String::new(),
            items: vec![ComposerDraftEntry {
                attachment: None,
                context: Some(page.clone()),
                markup: None,
            }],
            worktree: None,
        }),
    );
    assert_eq!(screen.view(false).context_chips[0].title, "here");
    let content = DraftContent::of(&screen.draft, &screen.attachments);
    assert_eq!(content.items[0].context, Some(page));
}

#[test]
fn a_failed_save_is_tried_again_with_the_next_departure_and_not_in_a_loop() {
    let mut screen = composer();
    open(&mut screen, None);
    type_text(&mut screen, "a");
    screen.sync_drafts(true);
    screen.update(Event::DraftSaveFailed {
        target: NEW,
        text: "a".to_owned(),
        items: Vec::new(),
        worktree: None,
    });
    assert_eq!(screen.sync_drafts(false), []);
    assert_eq!(saves(&screen.sync_drafts(true)), [(NEW, "a", 0)]);
}

#[test]
fn an_upload_that_settles_after_leaving_is_saved_to_its_own_draft() {
    let mut screen = composer();
    open(&mut screen, None);
    screen.attachments.push(DraftAttachment {
        local: 1,
        file_name: "shot.png".to_owned(),
        mime: AttachmentMime::Png,
        byte_size: 9,
        upload: Upload::InFlight,
        context: None,
        restored: false,
        markup: None,
    });
    assert_eq!(saves(&screen.sync_drafts(true)), [], "not uploaded yet");
    open(&mut screen, Some(thread().id));
    screen.update(Event::AttachmentUploaded {
        local: 1,
        result: Ok(image()),
    });
    assert_eq!(saves(&screen.sync_drafts(true)), [(NEW, "", 1)]);
}

fn thread() -> Chat {
    static CHAT: std::sync::LazyLock<Chat> = std::sync::LazyLock::new(|| chat("thread", 1, false));
    CHAT.clone()
}
