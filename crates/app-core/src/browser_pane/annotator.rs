//! Region annotations (plan 01a27bad): mark regions of the selected tab's page, each with a note,
//! and attach them to the composer as page region chips.
//!
//! The toolbar's annotate button turns it on ([`BrowserPaneInput::ToggleAnnotator`]); while it is
//! on, a row under the toolbar says so, counts the regions added and ends it (Done). Each region
//! is dragged out over the page; a small popover then takes a note ([`BrowserPaneInput::
//! SetAnnotationNote`]) and adds it ([`BrowserPaneInput::AddAnnotation`]) or discards it. Several
//! can be added before Done, which also adds a region still waiting for its note.
//!
//! - **Streamed tab.** The pane's own pointer input drives it: a left drag draws the region over
//!   the frames (the UI draws it, from the pane's points this model keeps), the wheel scrolls the
//!   page while no region waits for its note, and Esc discards the waiting region, else ends.
//!   Adding asks otd for the crop (`browser.tabs.capture`, a `Page.captureScreenshot` clip).
//! - **Native tab.** The webview runs the drawing itself ([`BrowserNativeAction::Annotate`]) and
//!   reports each region ([`BrowserPaneInput::NativeAnnotated`]); the popover sits in the row,
//!   since nothing the app draws can cover the webview. Adding asks the webview for a snapshot of
//!   the region ([`BrowserNativeAction::Snapshot`]), which comes back as
//!   [`BrowserPaneInput::NativeSnapshot`], without an image where the platform has none.
//!
//! A region's chip is attached once its crop comes back, or without one when the crop fails: the
//! rectangle and the note still say what the user meant. That holds after Done too. Annotating
//! ends on Done, and when the selected tab changes, navigates, stops streaming or the pane hides,
//! which drops a region still waiting for its note.

use std::collections::VecDeque;

use base64::Engine as _;
use ot_client::domain::{AnnotatedRegion, BrowserTabId};
use ot_client::{
    BrowserCaptured, BrowserInput, BrowserKeyKind, BrowserMouseButton, BrowserMouseKind,
};

use super::{BrowserEngine, BrowserNativeAction, BrowserPaneCommand, BrowserPaneModel, on_page};
use crate::FileInput;
use crate::context_chips::{PageChipInput, PageContext, PageRect};

/// A region smaller than this, either way, in points, is a click: nothing is drawn.
const MIN_SIDE: f64 = 4.0;

/// The popover's size in the pane's points, as the UI draws it: where it fits.
const POPOVER_WIDTH: f64 = 264.0;
const POPOVER_HEIGHT: f64 = 132.0;
/// Its gap to the region and to the pane's edges.
const POPOVER_GAP: f64 = 8.0;

/// A rectangle in the pane's points, from the page area's top left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BrowserViewRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl BrowserViewRect {
    pub(crate) fn spanning(a: (f64, f64), b: (f64, f64)) -> Self {
        Self {
            x: a.0.min(b.0),
            y: a.1.min(b.1),
            width: (a.0 - b.0).abs(),
            height: (a.1 - b.1).abs(),
        }
    }

    pub(crate) fn big_enough(&self) -> bool {
        self.width >= MIN_SIDE && self.height >= MIN_SIDE
    }

    /// Big enough one way: a line, which may be level or upright.
    pub(crate) fn long_enough(&self) -> bool {
        self.width >= MIN_SIDE || self.height >= MIN_SIDE
    }
}

/// A point in the pane's points, from the page area's top left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BrowserViewPoint {
    pub x: f64,
    pub y: f64,
}

/// Annotating, while it is on.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Annotating {
    pub(super) tab_id: BrowserTabId,
    /// The tab's webview draws the regions; the UI does over a streamed tab's frames.
    native: bool,
    /// The page's address when it started: a navigation ends it.
    url: String,
    /// A streamed drag in progress: where it started, and where the pointer is, in pane points.
    drag: Option<((f64, f64), (f64, f64))>,
    /// The region waiting for its note.
    draft: Option<Draft>,
    /// The streamed regions added, in pane points, numbered in order: the UI outlines them until
    /// the page scrolls.
    outlines: Vec<BrowserViewRect>,
    /// How many regions were added.
    added: usize,
    /// Bumped each time the note field should take the keyboard.
    focus: u64,
}

/// A region drawn and waiting for its note.
#[derive(Clone, Debug, PartialEq)]
struct Draft {
    /// Where it is drawn: in the pane's points on a streamed tab; in the page's viewport, in CSS
    /// pixels, on a native one.
    rect: BrowserViewRect,
    /// A native region, as its page reported it.
    native: Option<AnnotatedRegion>,
    note: String,
}

/// A region added, waiting for its crop.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Pending {
    tab_id: BrowserTabId,
    native: bool,
    note: String,
    /// A native region's address and rectangle; a streamed one's come with its crop.
    url: String,
    rect: PageRect,
}

/// Regions added and waiting for their crops, oldest first.
pub(super) type PendingRegions = VecDeque<Pending>;

/// The annotator as the pane draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserAnnotatorView {
    /// "Drag over the page to mark a region".
    pub hint: String,
    /// "2 added", once any is.
    pub added_label: Option<String>,
    /// "Done".
    pub done_label: String,
    /// The streamed regions added, numbered from 1 in order, in the pane's points.
    pub outlines: Vec<BrowserViewRect>,
    /// The streamed region being dragged out or waiting for its note, in the pane's points.
    pub drawing: Option<BrowserViewRect>,
    /// The note popover, while a region waits for its note.
    pub note: Option<BrowserAnnotationNoteView>,
}

/// The popover that takes a region's note.
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserAnnotationNoteView {
    /// Where its top left goes in the pane's points, beside the region; `None` on a native tab,
    /// where it sits in the annotator's row.
    pub at: Option<BrowserViewPoint>,
    /// "Region 3 · 320 × 120".
    pub title: String,
    pub note: String,
    pub placeholder: String,
    /// "Add".
    pub add_label: String,
    /// "Discard".
    pub discard_label: String,
    /// Bumped each time the field should take the keyboard.
    pub focus: u64,
}

/// The annotate button's label.
pub const ANNOTATE_LABEL: &str = "Annotate regions of the page";

impl BrowserPaneModel {
    /// The button: start annotating the selected tab, or end (Done).
    pub(super) fn toggle_annotator(&mut self) -> Vec<BrowserPaneCommand> {
        if self.annotating.is_some() {
            return self.done_annotating();
        }
        if !self.can_pick() {
            return Vec::new();
        }
        let Some(tab) = self.selected() else {
            return Vec::new();
        };
        let (tab_id, url) = (tab.id, tab.url.clone());
        let native = self.native_selected() == Some(tab_id);
        let mut commands = self.end_find();
        commands.extend(self.end_picking());
        self.annotating = Some(Annotating {
            tab_id,
            native,
            url,
            drag: None,
            draft: None,
            outlines: Vec::new(),
            added: 0,
            focus: 0,
        });
        if native {
            self.request_native(tab_id, BrowserNativeAction::Annotate { on: true });
        }
        commands
    }

    /// Done: add the region waiting for its note, if any, then end.
    fn done_annotating(&mut self) -> Vec<BrowserPaneCommand> {
        let mut commands = self.add_annotation();
        commands.extend(self.end_annotating());
        commands
    }

    /// Stop annotating: the regions come off the page. A region waiting for its note is dropped;
    /// those added still get their crops.
    pub(super) fn end_annotating(&mut self) -> Vec<BrowserPaneCommand> {
        if let Some(annotating) = self.annotating.take()
            && annotating.native
        {
            self.request_native(
                annotating.tab_id,
                BrowserNativeAction::Annotate { on: false },
            );
        }
        Vec::new()
    }

    /// End annotating when what it was on is gone: another tab, another page, no stream, no pane.
    pub(super) fn check_annotating(&mut self) -> Vec<BrowserPaneCommand> {
        let Some(annotating) = &self.annotating else {
            return Vec::new();
        };
        let still = self.visible()
            && self.selected().is_some_and(|tab| {
                tab.id == annotating.tab_id
                    && tab.url == annotating.url
                    && (self.engine(tab) == BrowserEngine::Native) == annotating.native
            })
            && (annotating.native
                || self
                    .stream
                    .is_some_and(|stream| stream.tab_id == annotating.tab_id));
        if still {
            Vec::new()
        } else {
            self.end_annotating()
        }
    }

    /// Pointer and key input on a streamed page while annotating: `None` when it is the page's.
    pub(super) fn annotate_input(
        &mut self,
        input: &BrowserInput,
    ) -> Option<Vec<BrowserPaneCommand>> {
        let annotating = self
            .annotating
            .as_mut()
            .filter(|annotating| !annotating.native)?;
        match input {
            BrowserInput::Mouse {
                event,
                x,
                y,
                button,
                ..
            } => {
                let point = (*x, *y);
                match (event, button) {
                    (BrowserMouseKind::Press, BrowserMouseButton::Left) => {
                        // A new drag replaces a region still waiting for its note.
                        annotating.draft = None;
                        annotating.drag = Some((point, point));
                    }
                    (BrowserMouseKind::Move, _) => {
                        if let Some((_, now)) = annotating.drag.as_mut() {
                            *now = point;
                        }
                    }
                    (BrowserMouseKind::Release, BrowserMouseButton::Left) => {
                        if let Some((start, _)) = annotating.drag.take() {
                            let rect = BrowserViewRect::spanning(start, point);
                            if rect.big_enough() {
                                annotating.draft = Some(Draft {
                                    rect,
                                    native: None,
                                    note: String::new(),
                                });
                                annotating.focus += 1;
                            }
                        }
                    }
                    _ => {}
                }
                Some(Vec::new())
            }
            // The page scrolls, unless a region waits for its note: it would move from under it.
            BrowserInput::Wheel { .. } => {
                if annotating.draft.is_some() || annotating.drag.is_some() {
                    Some(Vec::new())
                } else {
                    annotating.outlines.clear();
                    None
                }
            }
            BrowserInput::Key { event, key, .. } if key == "Escape" => {
                if !matches!(event, BrowserKeyKind::Down | BrowserKeyKind::RawDown) {
                    return Some(Vec::new());
                }
                Some(self.escape_annotation())
            }
            BrowserInput::Key { .. } | BrowserInput::Text { .. } => None,
        }
    }

    /// Esc: discard the region waiting for its note, else end.
    fn escape_annotation(&mut self) -> Vec<BrowserPaneCommand> {
        let Some(annotating) = self.annotating.as_ref() else {
            return Vec::new();
        };
        if annotating.draft.is_some() || annotating.drag.is_some() {
            return self.discard_annotation();
        }
        self.end_annotating()
    }

    /// The popover's note changed.
    pub(super) fn set_annotation_note(&mut self, text: String) -> Vec<BrowserPaneCommand> {
        if let Some(draft) = self
            .annotating
            .as_mut()
            .and_then(|annotating| annotating.draft.as_mut())
        {
            draft.note = text;
        }
        Vec::new()
    }

    /// The popover's Discard, or Esc in it: drop the region waiting for its note.
    pub(super) fn discard_annotation(&mut self) -> Vec<BrowserPaneCommand> {
        let Some(annotating) = self.annotating.as_mut() else {
            return Vec::new();
        };
        annotating.drag = None;
        if annotating.draft.take().is_some() && annotating.native {
            let tab_id = annotating.tab_id;
            self.request_native(tab_id, BrowserNativeAction::AnnotateDraft { keep: false });
        }
        Vec::new()
    }

    /// The popover's Add, or ↵ in it: add the region waiting for its note, which is attached once
    /// its crop comes back.
    pub(super) fn add_annotation(&mut self) -> Vec<BrowserPaneCommand> {
        let page_viewport = self.page_viewport();
        let (place, zoom) = (self.device_place(), self.zoom_factor());
        let Some(annotating) = self.annotating.as_mut() else {
            return Vec::new();
        };
        let Some(draft) = annotating.draft.take() else {
            return Vec::new();
        };
        annotating.added += 1;
        let tab_id = annotating.tab_id;
        if let Some(region) = draft.native {
            self.pending_regions.push_back(Pending {
                tab_id,
                native: true,
                note: draft.note,
                url: self.tabs.iter().find(|tab| tab.id == tab_id).map_or_else(
                    || region.url.clone(),
                    |tab| native_url(&region.url, &tab.url),
                ),
                rect: page_rect(region.doc_x, region.doc_y, region.width, region.height),
            });
            self.request_native(
                tab_id,
                BrowserNativeAction::Snapshot {
                    x: region.x,
                    y: region.y,
                    width: region.width,
                    height: region.height,
                },
            );
            self.request_native(tab_id, BrowserNativeAction::AnnotateDraft { keep: true });
            return Vec::new();
        }
        annotating.outlines.push(draft.rect);
        let Some(viewport) = page_viewport else {
            return Vec::new();
        };
        // The region in the page's points, as input there lands.
        let corner = |x: f64, y: f64| match on_page(
            BrowserInput::Mouse {
                event: BrowserMouseKind::Move,
                x,
                y,
                button: BrowserMouseButton::None,
                click_count: 0,
                modifiers: 0,
            },
            place,
            zoom,
        ) {
            BrowserInput::Mouse { x, y, .. } => (x, y),
            _ => (x, y),
        };
        let rect = draft.rect;
        let (left, top) = corner(rect.x, rect.y);
        let (right, bottom) = corner(rect.x + rect.width, rect.y + rect.height);
        self.pending_regions.push_back(Pending {
            tab_id,
            native: false,
            note: draft.note,
            url: String::new(),
            // In the viewport, until otd says where it is in the document.
            rect: page_rect(left, top, right - left, bottom - top),
        });
        vec![BrowserPaneCommand::Capture {
            tab_id,
            viewport,
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        }]
    }

    /// A native tab's page drew a region (`answer`, the script's JSON), or Esc was pressed in it
    /// (`null`).
    pub(super) fn native_annotated(
        &mut self,
        tab_id: &str,
        answer: &str,
    ) -> Vec<BrowserPaneCommand> {
        let Ok(tab_id) = tab_id.parse::<BrowserTabId>() else {
            return Vec::new();
        };
        let Some(annotating) = self
            .annotating
            .as_mut()
            .filter(|annotating| annotating.native && annotating.tab_id == tab_id)
        else {
            return Vec::new();
        };
        match serde_json::from_str::<Option<AnnotatedRegion>>(answer) {
            Ok(Some(region)) => {
                annotating.draft = Some(Draft {
                    rect: BrowserViewRect {
                        x: region.x,
                        y: region.y,
                        width: region.width,
                        height: region.height,
                    },
                    native: Some(region),
                    note: String::new(),
                });
                annotating.focus += 1;
                Vec::new()
            }
            Ok(None) => self.escape_annotation(),
            Err(err) => {
                self.error = Some(format!("The region could not be read: {err}"));
                Vec::new()
            }
        }
    }

    /// A native tab's webview took the snapshot of the oldest region added on it (`png`), or
    /// could not (`None`): its chip is attached.
    pub(super) fn native_snapshot(
        &mut self,
        tab_id: &str,
        png: Option<Vec<u8>>,
    ) -> Vec<BrowserPaneCommand> {
        let Ok(tab_id) = tab_id.parse::<BrowserTabId>() else {
            return Vec::new();
        };
        let Some(pending) = self.take_pending(tab_id, true) else {
            return Vec::new();
        };
        vec![BrowserPaneCommand::AttachPageChip(PageChipInput {
            context: PageContext::Region {
                url: pending.url,
                rect: pending.rect,
                note: pending.note,
            },
            crop: png.filter(|bytes| !bytes.is_empty()).map(png_image),
        })]
    }

    /// otd answered the crop of the oldest streamed region added on `tab_id`; `Err` with why it
    /// failed.
    pub(super) fn capture_answered(
        &mut self,
        tab_id: BrowserTabId,
        answer: Result<BrowserCaptured, String>,
    ) -> Vec<BrowserPaneCommand> {
        let Some(pending) = self.take_pending(tab_id, false) else {
            return Vec::new();
        };
        let (url, rect, crop) = match answer {
            Ok(captured) => (
                captured.url,
                PageRect {
                    x: captured.x,
                    y: captured.y,
                    width: captured.width,
                    height: captured.height,
                },
                captured
                    .crop
                    .as_deref()
                    .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
                    .map(png_image),
            ),
            // Still worth attaching: the note says what the user meant.
            Err(message) => {
                self.error = Some(format!("The region could not be captured: {message}"));
                let url = self
                    .tabs
                    .iter()
                    .find(|tab| tab.id == tab_id)
                    .map(|tab| tab.url.clone())
                    .unwrap_or_default();
                (url, pending.rect, None)
            }
        };
        vec![BrowserPaneCommand::AttachPageChip(PageChipInput {
            context: PageContext::Region {
                url,
                rect,
                note: pending.note,
            },
            crop,
        })]
    }

    fn take_pending(&mut self, tab_id: BrowserTabId, native: bool) -> Option<Pending> {
        let index = self
            .pending_regions
            .iter()
            .position(|pending| pending.tab_id == tab_id && pending.native == native)?;
        self.pending_regions.remove(index)
    }

    pub(super) fn annotator_view(&self) -> Option<BrowserAnnotatorView> {
        let annotating = self.annotating.as_ref()?;
        let drawing = match (&annotating.drag, &annotating.draft) {
            _ if annotating.native => None,
            (Some((start, now)), _) => Some(BrowserViewRect::spanning(*start, *now)),
            (None, Some(draft)) => Some(draft.rect),
            (None, None) => None,
        };
        let note = annotating.draft.as_ref().map(|draft| {
            let rect = draft
                .native
                .as_ref()
                .map_or(draft.rect, |region| BrowserViewRect {
                    width: region.width,
                    height: region.height,
                    ..draft.rect
                });
            BrowserAnnotationNoteView {
                at: (!annotating.native).then(|| self.popover_at(draft.rect)),
                title: format!(
                    "Region {} \u{b7} {}",
                    annotating.added + 1,
                    super::size_label(whole_side(rect.width), whole_side(rect.height))
                ),
                note: draft.note.clone(),
                placeholder: "What about it? (optional)".to_owned(),
                add_label: "Add".to_owned(),
                discard_label: "Discard".to_owned(),
                focus: annotating.focus,
            }
        });
        Some(BrowserAnnotatorView {
            hint: "Drag over the page to mark a region".to_owned(),
            added_label: (annotating.added > 0).then(|| format!("{} added", annotating.added)),
            done_label: "Done".to_owned(),
            outlines: if annotating.native {
                Vec::new()
            } else {
                annotating.outlines.clone()
            },
            drawing,
            note,
        })
    }

    /// Where the note popover goes for a region at `rect`: below it, else above, else over its
    /// top; kept inside the pane.
    fn popover_at(&self, rect: BrowserViewRect) -> BrowserViewPoint {
        let (width, height) = self
            .viewport
            .map_or((f64::MAX, f64::MAX), |pane| (pane.width, pane.height));
        let x = rect
            .x
            .min(width - POPOVER_WIDTH - POPOVER_GAP)
            .max(POPOVER_GAP);
        let below = rect.y + rect.height + POPOVER_GAP;
        let above = rect.y - POPOVER_GAP - POPOVER_HEIGHT;
        let y = if below + POPOVER_HEIGHT <= height - POPOVER_GAP {
            below
        } else if above >= POPOVER_GAP {
            above
        } else {
            (rect.y + POPOVER_GAP)
                .min(height - POPOVER_HEIGHT - POPOVER_GAP)
                .max(POPOVER_GAP)
        };
        BrowserViewPoint { x, y }
    }
}

fn png_image(bytes: Vec<u8>) -> FileInput {
    FileInput {
        file_name: String::new(),
        mime: "image/png".to_owned(),
        bytes,
    }
}

/// A native region's rectangle in the document, in whole CSS pixels.
fn page_rect(x: f64, y: f64, width: f64, height: f64) -> PageRect {
    PageRect {
        x: whole(x),
        y: whole(y),
        width: whole_side(width),
        height: whole_side(height),
    }
}

/// The host's address of a native page at `url`, whose tab is at `tab_url`: through a tunnel the
/// page's own origin is a loopback stand-in.
fn native_url(url: &str, tab_url: &str) -> String {
    match (super::origin_of(url), super::origin_of(tab_url)) {
        (Some(own), Some(host)) if own != host => super::with_origin(url, host),
        _ => url.to_owned(),
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a page coordinate, rounded and clamped to i32"
)]
fn whole(value: f64) -> i32 {
    if value.is_finite() {
        value
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    } else {
        0
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a size, rounded and clamped to u32"
)]
fn whole_side(value: f64) -> u32 {
    if value.is_finite() {
        value.round().clamp(0.0, f64::from(u32::MAX)) as u32
    } else {
        0
    }
}
