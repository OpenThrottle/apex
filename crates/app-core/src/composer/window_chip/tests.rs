use ot_client::ComposerDraftEntry;
use ot_client::domain::{Attachment, AttachmentId, DriverCapabilities, UnixMillis};

use super::*;
use crate::composer::Event;
use crate::composer::drafts::DraftContent;
use crate::composer::tests::{caps, imaging};
use crate::context_chips::ContextChipKind;

fn capture() -> Capture {
    Capture {
        png: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2],
        app_name: "Safari".to_owned(),
        window_title: "Orders".to_owned(),
        text: Some("Button: Export".to_owned()),
        text_cut: false,
    }
}

/// Add `capture`, whose picture must upload; its chip's id.
fn add(screen: &mut ComposerScreen, capture: Capture) -> u64 {
    let effects = screen.add_window(capture).expect("the draft takes it");
    let [
        Effect::UploadAttachment {
            local, file_name, ..
        },
    ] = effects.as_slice()
    else {
        panic!("the picture uploads: {effects:?}");
    };
    assert_eq!(file_name, "window.png");
    *local
}

fn picture() -> Attachment {
    Attachment {
        id: AttachmentId::new_v7(),
        mime: AttachmentMime::Png,
        byte_size: 10,
        file_name: FILE_NAME.to_owned(),
        created_at: UnixMillis(0),
        turn_id: None,
    }
}

fn upload(screen: &mut ComposerScreen, local: u64) -> Attachment {
    let picture = picture();
    screen.update(Event::AttachmentUploaded {
        local,
        result: Ok(picture.clone()),
    });
    picture
}

fn sent(screen: &mut ComposerScreen) -> (String, Vec<AttachmentId>) {
    let effects = screen.update(Event::SendTapped);
    let [
        Effect::SendChat {
            prompt,
            attachments,
            ..
        },
    ] = effects.as_slice()
    else {
        panic!("a send: {effects:?}");
    };
    (prompt.clone(), attachments.clone())
}

#[test]
fn a_window_is_one_chip_sent_with_its_picture_and_text() {
    let mut screen = imaging();
    let local = add(&mut screen, capture());
    let view = screen.view(false);
    assert!(view.attachments.is_empty(), "not drawn as an image chip");
    let [chip] = view.context_chips.as_slice() else {
        panic!("one chip: {:?}", view.context_chips);
    };
    assert_eq!(chip.kind, ContextChipKind::Window);
    assert_eq!(
        (chip.title.as_str(), chip.detail.as_str()),
        ("Orders", "Safari")
    );
    assert_eq!(chip.app_text.as_deref(), Some("Button: Export"));
    assert_eq!(chip.image_key, Some(format!("local-{local}")));
    assert_eq!(view.draft, "look", "it leaves no token");

    let picture = upload(&mut screen, local);
    let (prompt, attachments) = sent(&mut screen);
    assert_eq!(attachments, [picture.id]);
    assert!(
        prompt.starts_with(
            "look\n\nThe user captured this window (screenshot attached):\n<window-content app=\"Safari\">"
        ),
        "{prompt}"
    );
    assert!(prompt.contains("Button: Export"), "{prompt}");
}

#[test]
fn removing_the_chip_removes_its_picture_and_its_text() {
    let mut screen = imaging();
    let local = add(&mut screen, capture());
    assert_eq!(
        screen.update(Event::AttachmentRemoved(local)),
        [Effect::CancelAttachmentUpload { local }]
    );
    let local = add(&mut screen, capture());
    upload(&mut screen, local);
    screen.update(Event::AttachmentRemoved(local));
    assert!(screen.view(false).context_chips.is_empty());
    assert_eq!(sent(&mut screen), ("look".to_owned(), Vec::new()));
}

#[test]
fn a_driver_that_takes_no_pictures_gets_the_picture_as_a_file() {
    let mut screen = imaging();
    let (checkouts, repositories) = (screen.checkouts.clone(), screen.repositories.clone());
    screen.update(Event::SetupLoaded {
        capabilities: vec![DriverCapabilities {
            images: false,
            ..caps()
        }],
        checkouts,
        repositories,
    });
    let local = add(&mut screen, capture());
    assert_eq!(
        screen.view(false).image_note.as_deref(),
        Some("This agent gets the image as a file, not a picture.")
    );
    let picture = upload(&mut screen, local);
    assert_eq!(sent(&mut screen).1, [picture.id]);
}

#[test]
fn a_draft_that_cannot_take_it_hands_the_window_back() {
    let mut screen = imaging();
    for _ in 0..MAX_TURN_ATTACHMENTS {
        add(&mut screen, capture());
    }
    let refused = |screen: &mut ComposerScreen| {
        let refused = screen.add_window(capture()).expect_err("refused");
        assert_eq!(refused.capture, capture());
        refused.reason
    };
    assert_eq!(refused(&mut screen), WindowRefusal::Full);
    assert_eq!(screen.attachments.len(), MAX_TURN_ATTACHMENTS);

    let mut screen = imaging();
    screen.update(Event::SendTapped);
    assert_eq!(refused(&mut screen), WindowRefusal::Sending);

    let mut screen = imaging();
    screen.chat_id = Some(ot_client::domain::ChatId::new_v7());
    screen.driver = "gone".to_owned();
    assert_eq!(refused(&mut screen), WindowRefusal::ReadOnly);
    assert!(screen.attachments.is_empty());
}

#[test]
fn a_picture_that_cannot_be_sent_is_left_out_and_said() {
    let mut screen = imaging();
    let effects = screen.add_window(Capture {
        png: Vec::new(),
        ..capture()
    });
    assert_eq!(effects, Ok(Vec::new()));
    let view = screen.view(false);
    assert_eq!(
        view.attachment_error.as_deref(),
        Some("window.png is empty.")
    );
    assert_eq!(view.context_chips[0].image_key, None);
    let (prompt, attachments) = sent(&mut screen);
    assert!(attachments.is_empty());
    assert!(!prompt.contains("screenshot"), "{prompt}");
}

/// What `otd` answers for the saved items, read by another run of the app.
fn read_back(items: &[ot_client::ComposerDraftItem], picture: &Attachment) -> ComposerScreen {
    let entries = items
        .iter()
        .map(|item| {
            assert_eq!(item.attachment_id, Some(picture.id));
            let json = serde_json::to_string(&item.context).expect("json");
            ComposerDraftEntry {
                attachment: Some(picture.clone()),
                context: serde_json::from_str(&json).expect("the saved form"),
                markup: None,
            }
        })
        .collect();
    let mut screen = imaging();
    screen.attachments = screen.restored_chips(entries);
    screen
}

#[test]
fn a_window_survives_a_saved_draft_and_a_stash() {
    let mut screen = imaging();
    let local = add(&mut screen, capture());
    let picture = upload(&mut screen, local);
    let prompt = screen.send_prompt();
    let draft = DraftContent::of(&screen.draft, &screen.attachments);

    let effects = screen.update(Event::StashKey);
    let stashed = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::AddStash { content, .. } => Some(content.items.clone()),
            _ => None,
        })
        .expect("stashed");
    assert_eq!(stashed, draft.items);

    let mut restored = read_back(&stashed, &picture);
    let chip = restored.view(false).context_chips[0].clone();
    assert_eq!(chip.image_key, Some(picture.id.to_string()));
    assert_eq!(chip.app_text.as_deref(), Some("Button: Export"));
    assert_eq!(restored.send_prompt(), prompt);
    assert_eq!(sent(&mut restored).1, [picture.id]);
}

#[test]
fn a_picture_that_failed_to_upload_is_kept_and_uploads_again() {
    let mut screen = imaging();
    let local = add(&mut screen, capture());
    let retry = |screen: &ComposerScreen| screen.view(false).context_chips[0].retry.clone();
    assert_eq!(retry(&screen), None, "still uploading");
    screen.update(Event::AttachmentUploaded {
        local,
        result: Err(crate::client::ClientFailure::unreachable("gone")),
    });
    assert_eq!(
        retry(&screen),
        Some(crate::app::Intent::RetryChatAttachment {
            attachment_id: local.to_string()
        })
    );
    let [Effect::UploadAttachment { bytes, .. }] = &screen.retry_window(local)[..] else {
        panic!("uploads again");
    };
    assert_eq!(*bytes, capture().png);
    assert_eq!(retry(&screen), None);
    assert_eq!(screen.retry_window(local), [], "one upload at a time");
    upload(&mut screen, local);
    assert!(screen.window_pictures.is_empty(), "not kept once uploaded");
}
