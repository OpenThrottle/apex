use ot_client::domain::{Attachment, AttachmentId, AttachmentMime, UnixMillis};
use ot_client::{Mark, MarkShape};

use super::*;
use crate::chat_prefs::ChatPrefs;
use crate::client::FailureKind;
use crate::composer::Event;
use crate::composer::drafts::DraftContent;

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2];

fn uploaded(screen: &mut ComposerScreen, local: u64) -> AttachmentId {
    let id = AttachmentId::new_v7();
    screen.update(Event::AttachmentUploaded {
        local,
        result: Ok(Attachment {
            id,
            mime: AttachmentMime::Png,
            byte_size: 10,
            file_name: "shot.png".to_owned(),
            created_at: UnixMillis(0),
            turn_id: None,
        }),
    });
    id
}

fn upload_of(effects: &[Effect]) -> u64 {
    effects
        .iter()
        .find_map(|e| match e {
            Effect::UploadAttachment { local, .. } => Some(*local),
            _ => None,
        })
        .expect("an upload")
}

fn input(screen: &mut ComposerScreen, input: MarkupInput) -> Vec<Effect> {
    screen.update(Event::Markup(input))
}

/// A composer with one uploaded image, and the editor open on it, sized `1000 × 500`.
fn editing() -> (ComposerScreen, AttachmentId) {
    let mut screen = ComposerScreen::new(ChatPrefs::default());
    screen.set_online(true);
    screen.update(Event::SetupLoaded {
        capabilities: vec![crate::composer::tests::caps()],
        checkouts: Vec::new(),
        repositories: Vec::new(),
    });
    let effects = screen.update(Event::FilesAttached {
        files: vec![FileInput {
            file_name: "shot.jpg".to_owned(),
            mime: "image/png".to_owned(),
            bytes: PNG.to_vec(),
        }],
        paste_has_text: false,
    });
    let id = uploaded(&mut screen, upload_of(&effects));
    open(&mut screen, id);
    (screen, id)
}

fn open(screen: &mut ComposerScreen, id: AttachmentId) {
    input(
        screen,
        MarkupInput::Start {
            attachment_id: id.to_string(),
        },
    );
    let original = screen.markup.as_ref().and_then(|e| e.original.uploaded());
    screen.update(Event::MarkupImageLoaded {
        id: original.expect("an editor"),
        result: Ok(()),
    });
    input(
        screen,
        MarkupInput::ImageSize {
            width: 1000,
            height: 500,
        },
    );
}

/// A pointer on a picture drawn `view_width` wide, half as tall.
fn at(x: i32, y: i32, view_width: u32) -> MarkPointer {
    MarkPointer {
        x,
        y,
        view_width,
        view_height: view_width / 2,
    }
}

fn drag(screen: &mut ComposerScreen, from: (i32, i32), to: (i32, i32), view_width: u32) {
    input(screen, MarkupInput::Press(at(from.0, from.1, view_width)));
    input(screen, MarkupInput::Move(at(to.0, to.1, view_width)));
    input(screen, MarkupInput::Release(at(to.0, to.1, view_width)));
}

fn marks(screen: &ComposerScreen) -> Vec<Mark> {
    screen
        .markup
        .as_ref()
        .map(|e| e.marks.clone())
        .unwrap_or_default()
}

fn rect(x: i32, y: i32, width: u32, height: u32) -> MarkShape {
    MarkShape::Rect {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn a_mark_lands_at_the_same_pixels_however_large_the_picture_is_drawn() {
    let (mut screen, _) = editing();
    input(&mut screen, MarkupInput::Tool(MarkTool::Rect));
    // A quarter size, then full size: the same place on the picture.
    drag(&mut screen, (25, 25), (100, 75), 250);
    drag(&mut screen, (100, 100), (400, 300), 1000);
    let drawn = marks(&screen);
    assert_eq!(drawn[0].shape, rect(100, 100, 300, 200));
    assert_eq!(drawn[0], drawn[1]);
    let view = screen.markup_view().expect("open");
    assert!(view.svg.contains("width=\"1000\" height=\"500\""));
    assert!(
        view.svg
            .contains("x=\"100\" y=\"100\" width=\"300\" height=\"200\"")
    );
}

#[test]
fn a_click_draws_nothing_and_a_level_arrow_does() {
    let (mut screen, _) = editing();
    input(&mut screen, MarkupInput::Tool(MarkTool::Rect));
    drag(&mut screen, (10, 10), (11, 40), 500);
    assert_eq!(marks(&screen), []);
    input(&mut screen, MarkupInput::Tool(MarkTool::Arrow));
    drag(&mut screen, (10, 10), (100, 10), 500);
    assert_eq!(marks(&screen).len(), 1);
    // A drag that leaves the picture stops at its edge.
    drag(&mut screen, (10, 10), (900, -40), 500);
    assert_eq!(
        marks(&screen)[1].shape,
        MarkShape::Arrow {
            from: (20, 20),
            to: (1000, 0)
        }
    );
}

#[test]
fn undo_redo_and_clear() {
    let (mut screen, _) = editing();
    drag(&mut screen, (10, 10), (20, 20), 500);
    input(&mut screen, MarkupInput::Tool(MarkTool::Text));
    input(&mut screen, MarkupInput::Press(at(50, 50, 500)));
    input(&mut screen, MarkupInput::Text("a < b".to_owned()));
    input(&mut screen, MarkupInput::CommitText);
    assert_eq!(marks(&screen).len(), 2);
    assert!(
        screen
            .markup_view()
            .is_some_and(|v| v.svg.contains("a &lt; b"))
    );
    input(&mut screen, MarkupInput::Undo);
    assert_eq!(marks(&screen).len(), 1);
    input(&mut screen, MarkupInput::Redo);
    assert_eq!(marks(&screen).len(), 2);
    input(&mut screen, MarkupInput::Clear);
    assert_eq!(marks(&screen), []);
    input(&mut screen, MarkupInput::Undo);
    assert_eq!(marks(&screen).len(), 2, "a clear is undone");
    input(&mut screen, MarkupInput::Undo);
    input(&mut screen, MarkupInput::Tool(MarkTool::Pen));
    drag(&mut screen, (60, 60), (70, 70), 500);
    assert!(screen.markup_view().is_some_and(|v| !v.can_redo));
}

#[test]
fn done_puts_the_flattened_png_on_the_chip_which_reopens_and_reverts() {
    let (mut screen, original) = editing();
    drag(&mut screen, (10, 10), (20, 20), 500);
    input(&mut screen, MarkupInput::Dismiss);
    assert!(screen.markup.is_some(), "a change is not dismissed");
    assert_eq!(input(&mut screen, MarkupInput::Done), []);
    assert!(screen.markup_view().is_some_and(|v| v.flatten));
    let effects = input(&mut screen, MarkupInput::Flattened { png: PNG.to_vec() });
    let flattened = upload_of(&effects);
    assert!(screen.markup_view().is_none());
    // While it uploads the saved draft still names the original.
    let saved = DraftContent::of("", &screen.attachments);
    assert_eq!(saved.items[0].attachment_id, Some(original));
    let marked = uploaded(&mut screen, flattened);
    let view = screen.view(false);
    assert_eq!(view.attachments[0].file_name, "shot.png");
    assert_eq!(view.attachments[0].attachment_id, Some(marked.to_string()));
    let saved = DraftContent::of("", &screen.attachments);
    let kept = saved.items[0].markup.as_ref().expect("kept");
    assert_eq!(kept.original_attachment_id, original);
    assert_eq!(kept.marks.len(), 1);
    assert_eq!(screen.markup_offer(&marked.to_string()), (true, true));

    // Reopened: the original under the marks, which undo takes off.
    open(&mut screen, marked);
    assert_eq!(marks(&screen).len(), 1);
    assert_eq!(
        screen.markup_view().map(|v| v.image_key),
        Some(markup_key(original))
    );
    input(&mut screen, MarkupInput::Undo);
    assert_eq!(marks(&screen), []);
    input(&mut screen, MarkupInput::Cancel);

    input(
        &mut screen,
        MarkupInput::Revert {
            attachment_id: marked.to_string(),
        },
    );
    let view = screen.view(false);
    assert_eq!(view.attachments[0].file_name, "shot.jpg");
    assert_eq!(
        view.attachments[0].attachment_id,
        Some(original.to_string())
    );
}

#[test]
fn a_failed_upload_gives_the_chip_back() {
    let (mut screen, original) = editing();
    drag(&mut screen, (10, 10), (20, 20), 500);
    input(&mut screen, MarkupInput::Done);
    let effects = input(&mut screen, MarkupInput::Flattened { png: PNG.to_vec() });
    screen.update(Event::AttachmentUploaded {
        local: upload_of(&effects),
        result: Err(ClientFailure::new(FailureKind::Other, "disk full")),
    });
    let view = screen.view(false);
    assert_eq!(
        view.attachments[0].attachment_id,
        Some(original.to_string())
    );
    assert!(
        view.attachment_error
            .is_some_and(|e| e.starts_with("The marks could not be saved"))
    );
}
