use ot_client::domain::{
    Attachment, AttachmentId, AttachmentMime, ChatId, ComposerStashId, UnixMillis,
};
use ot_client::{ComposerDraftEntry, ComposerStash};

use super::*;
use crate::FileInput;
use crate::chat_prefs::ChatPrefs;
use crate::client::FailureKind;
use crate::composer::Event;
use crate::composer::tests::ready;

fn composer() -> ComposerScreen {
    let (mut screen, _) = ready(ChatPrefs::default());
    open(&mut screen, None);
    screen
}

fn open(screen: &mut ComposerScreen, chat_id: Option<ChatId>) {
    screen.update(Event::Opened {
        chat_id,
        chat: None,
        plan_id: None,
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

fn stash(text: &str, attachment: Option<Attachment>) -> ComposerStash {
    ComposerStash {
        id: ComposerStashId::new_v7(),
        text: text.to_owned(),
        items: attachment
            .into_iter()
            .map(|a| ComposerDraftEntry {
                attachment: Some(a),
                context: None,
                markup: None,
            })
            .collect(),
        stashed_at: UnixMillis(1),
    }
}

/// Type `text` and attach a PNG; returns the upload's chip id.
fn write(screen: &mut ComposerScreen, text: &str) -> u64 {
    screen.update(Event::DraftChanged(text.to_owned()));
    let effects = screen.update(Event::FilesAttached {
        files: vec![FileInput {
            file_name: "notes.md".to_owned(),
            mime: "text/markdown".to_owned(),
            bytes: b"# notes".to_vec(),
        }],
        paste_has_text: false,
    });
    effects
        .iter()
        .find_map(|e| match e {
            Effect::UploadAttachment { local, .. } => Some(*local),
            _ => None,
        })
        .unwrap_or_default()
}

fn uploaded(screen: &mut ComposerScreen, local: u64) -> Attachment {
    let attachment = image();
    screen.update(Event::AttachmentUploaded {
        local,
        result: Ok(attachment.clone()),
    });
    attachment
}

fn added(effects: &[Effect]) -> Option<&ComposerStashContent> {
    effects.iter().find_map(|e| match e {
        Effect::AddStash { content } => Some(content),
        _ => None,
    })
}

#[test]
fn the_key_stashes_text_and_attachments_and_empties_only_once_stored() {
    let mut screen = composer();
    let local = write(&mut screen, "half written");
    assert!(
        added(&screen.update(Event::StashKey)).is_none(),
        "uploading"
    );
    assert!(screen.error.is_some());
    let attachment = uploaded(&mut screen, local);

    let effects = screen.update(Event::StashKey);
    let content = added(&effects).cloned().unwrap_or_default();
    assert_eq!(content.text, "half written");
    assert_eq!(content.items[0].attachment_id, Some(attachment.id));
    assert_eq!(screen.draft, "half written", "kept until otd has it");
    screen.update(Event::StashAdded(Ok(())));
    assert_eq!(screen.draft, "");
    assert!(screen.attachments.is_empty());
}

#[test]
fn a_refused_stash_keeps_the_draft_and_says_why() {
    let mut screen = composer();
    screen.update(Event::DraftChanged("keep me".to_owned()));
    screen.update(Event::StashKey);
    screen.update(Event::StashAdded(Err(ClientFailure::new(
        FailureKind::Other,
        "You have 100 stashes. Delete one to stash this draft.",
    ))));
    assert_eq!(screen.draft, "keep me");
    assert_eq!(
        screen.error.as_deref(),
        Some("You have 100 stashes. Delete one to stash this draft.")
    );
}

#[test]
fn an_empty_composer_lists_the_stashes_and_a_pick_brings_both_back() {
    let mut screen = composer();
    assert_eq!(screen.update(Event::StashKey), [Effect::ListStashes]);
    assert_eq!(screen.stashes.view(), None, "until otd answers");
    let held = stash("\n  first line\nsecond", Some(image()));
    screen.update(Event::StashesListed(Ok(vec![held.clone()])));
    let rows = screen.stashes.view().unwrap_or_default();
    assert_eq!(rows[0].title, "first line");
    assert_eq!(rows[0].detail, "1 attachment");

    let effects = screen.update(Event::StashPicked(held.id));
    assert!(effects.contains(&Effect::TakeStash {
        id: held.id,
        replacement: None,
    }));
    assert_eq!(screen.stashes.view(), None);
    screen.update(Event::StashTaken(Ok(held.clone())));
    assert_eq!(screen.draft, held.text);
    assert_eq!(screen.attachments.len(), 1);
}

#[test]
fn a_pick_over_a_draft_stashes_it_in_the_same_call() {
    let mut screen = composer();
    screen.update(Event::DraftChanged("current".to_owned()));
    let held = stash("older", None);
    let effects = screen.update(Event::StashPicked(held.id));
    assert!(effects.contains(&Effect::TakeStash {
        id: held.id,
        replacement: Some(ComposerStashContent {
            text: "current".to_owned(),
            items: Vec::new(),
        }),
    }));
    screen.update(Event::StashTaken(Ok(held)));
    assert_eq!(screen.draft, "older");
}

#[test]
fn what_is_typed_while_otd_answers_stays() {
    let mut screen = composer();
    let held = stash("older", None);
    screen.update(Event::StashPicked(held.id));
    screen.update(Event::DraftChanged("typed since".to_owned()));
    screen.update(Event::StashTaken(Ok(held)));
    assert_eq!(screen.draft, "older\n\ntyped since");
}

#[test]
fn an_answer_after_switching_threads_settles_the_thread_that_asked() {
    let mut screen = composer();
    let (first, second) = (ChatId::new_v7(), ChatId::new_v7());
    open(&mut screen, Some(first));
    screen.update(Event::DraftChanged("leaving".to_owned()));
    screen.update(Event::StashKey);
    open(&mut screen, Some(second));
    screen.update(Event::DraftChanged("other".to_owned()));
    screen.update(Event::StashAdded(Ok(())));
    assert_eq!(screen.draft, "other");
    open(&mut screen, Some(first));
    assert_eq!(screen.draft, "");
}

/// Every chip kind, stashed and brought back, and kept by the draft in the same form (plan
/// 01a29437).
#[test]
fn every_chip_kind_survives_a_stash_and_a_draft() {
    use crate::context_chips::{PageChipInput, PageContext, PageRect, ReviewNote, TerminalExcerpt};

    let mut screen = composer();
    screen.update(Event::DraftChanged("see".to_owned()));
    for context in [
        PageContext::Element {
            url: "https://example.com/".to_owned(),
            selector: "button".to_owned(),
            text: "Go".to_owned(),
            outer_html: "<button>Go</button>".to_owned(),
        },
        PageContext::Region {
            url: "https://example.com/".to_owned(),
            rect: PageRect {
                x: 1,
                y: 2,
                width: 3,
                height: 4,
            },
            note: "here".to_owned(),
        },
    ] {
        screen.update(Event::PageChipAdded(PageChipInput {
            context,
            crop: None,
        }));
    }
    screen.update(Event::ReviewCommentAdded(ReviewNote {
        path: "a.rs".to_owned(),
        line: 3,
        removed: false,
        repository: None,
        line_text: "x".to_owned(),
        comment: "why".to_owned(),
        commit: None,
        end_line: None,
        in_file: false,
    }));
    screen.update(Event::TerminalExcerptAdded(
        TerminalExcerpt::new("zsh", "boom").expect("an excerpt"),
    ));
    let before = screen.view(false);
    assert_eq!(before.context_chips.len(), 4);
    let prompt = screen.send_prompt();

    let effects = screen.update(Event::StashKey);
    let content = added(&effects).expect("stashed").clone();
    let entries: Vec<ComposerDraftEntry> = content
        .items
        .iter()
        .map(|item| ComposerDraftEntry {
            attachment: None,
            context: item.context.clone(),
            markup: None,
        })
        .collect();

    // As the draft, and as the stash, read back by another run of the app.
    let mut restored = composer();
    restored.draft = content.text.clone();
    restored.attachments = restored.restored_chips(entries);
    assert_eq!(restored.send_prompt(), prompt);
    assert_eq!(
        DraftContent::of(&restored.draft, &restored.attachments).items,
        content.items
    );
    let titles = |v: &crate::composer::ComposerView| {
        v.context_chips
            .iter()
            .map(|c| (c.kind, c.title.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(titles(&restored.view(false)), titles(&before));
}
