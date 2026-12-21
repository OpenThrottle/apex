//! Mark up (plan 01a29437): pen, arrow, rectangle and text drawn over an unsent image. The editor
//! keeps marks in the image's own pixels, so neither zoom nor window size moves them, and draws
//! them as one SVG the size of the image. The UI shows that SVG over the picture and, on Done,
//! draws both onto a canvas of the image's full size; the PNG takes the original's place on the
//! chip. The original stays with the chip (and its saved draft) until the message is sent.

use std::fmt::Write as _;

use ot_client::domain::{AttachmentId, AttachmentMime};
use ot_client::{Mark, MarkColor, MarkShape};

use super::{ComposerScreen, OFFLINE_REASON};
use crate::FileInput;
use crate::attachments::{self, DraftAttachment, Markup, Upload};
use crate::browser_pane::BrowserViewRect;
use crate::client::ClientFailure;
use crate::effect::Effect;

/// What the pointer draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MarkTool {
    #[default]
    Pen,
    Arrow,
    Rect,
    Text,
}

impl MarkTool {
    pub const ALL: [Self; 4] = [Self::Pen, Self::Arrow, Self::Rect, Self::Text];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pen => "Pen",
            Self::Arrow => "Arrow",
            Self::Rect => "Rectangle",
            Self::Text => "Text",
        }
    }
}

const COLORS: [MarkColor; 6] = [
    MarkColor::Red,
    MarkColor::Yellow,
    MarkColor::Green,
    MarkColor::Blue,
    MarkColor::Black,
    MarkColor::White,
];

const fn color_name(color: MarkColor) -> &'static str {
    match color {
        MarkColor::Red => "Red",
        MarkColor::Yellow => "Yellow",
        MarkColor::Green => "Green",
        MarkColor::Blue => "Blue",
        MarkColor::Black => "Black",
        MarkColor::White => "White",
    }
}

/// The color as drawn into the picture: the same in light and dark.
const fn hex(color: MarkColor) -> &'static str {
    match color {
        MarkColor::Red => "#e5332a",
        MarkColor::Yellow => "#ffcc00",
        MarkColor::Green => "#28a745",
        MarkColor::Blue => "#1a73e8",
        MarkColor::Black => "#111111",
        MarkColor::White => "#ffffff",
    }
}

/// Where the pointer is, from the drawn picture's top left, and how large the picture is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarkPointer {
    pub x: i32,
    pub y: i32,
    pub view_width: u32,
    pub view_height: u32,
}

/// What can be done to Mark up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkupInput {
    /// Open the editor on the chip holding this attachment.
    Start {
        attachment_id: String,
    },
    /// Put the original back on the chip holding this attachment.
    Revert {
        attachment_id: String,
    },
    /// The picture is on screen: its size in its own pixels.
    ImageSize {
        width: u32,
        height: u32,
    },
    Tool(MarkTool),
    Color(MarkColor),
    Press(MarkPointer),
    Move(MarkPointer),
    Release(MarkPointer),
    /// The text being written.
    Text(String),
    CommitText,
    DiscardText,
    Undo,
    Redo,
    Clear,
    /// Draw the picture at its own size instead of fitted to the window.
    ActualSize(bool),
    /// Flatten the marks into the picture.
    Done,
    /// Escape or the backdrop: close, unless that would lose a change.
    Dismiss,
    /// Close, dropping what changed.
    Cancel,
    /// The UI drew the picture and its marks into this PNG.
    Flattened {
        png: Vec<u8>,
    },
    FlattenFailed {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkColorView {
    pub color: MarkColor,
    pub label: String,
    pub hex: String,
    pub selected: bool,
}

/// The text being written, where it starts as fractions of the picture, in thousandths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkTextView {
    pub left: u32,
    pub top: u32,
    pub text: String,
}

/// The Mark up dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkupView {
    /// The original's key in the image cache (`Controller::attachment_image`).
    pub image_key: String,
    pub file_name: String,
    pub loading: bool,
    /// The picture's size in its own pixels; 0 until the UI has said.
    pub width: u32,
    pub height: u32,
    /// The marks, as an SVG the size of the picture; empty until the size is known.
    pub svg: String,
    pub tool: MarkTool,
    pub colors: Vec<MarkColorView>,
    pub can_undo: bool,
    pub can_redo: bool,
    pub can_clear: bool,
    pub can_finish: bool,
    pub actual_size: bool,
    /// Draw `svg` over the picture now and answer with [`MarkupInput::Flattened`].
    pub flatten: bool,
    pub text: Option<MarkTextView>,
    pub error: Option<String>,
}

/// The open editor.
#[derive(Debug)]
pub(super) struct Editor {
    /// The chip being marked up.
    local: u64,
    original: DraftAttachment,
    ready: bool,
    size: Option<(u32, u32)>,
    marks: Vec<Mark>,
    /// The marks as the chip has them: nothing changed while `marks` equals this.
    initial: Vec<Mark>,
    past: Vec<Vec<Mark>>,
    future: Vec<Vec<Mark>>,
    tool: MarkTool,
    color: MarkColor,
    /// The mark being dragged out, and where it started in the view.
    drag: Option<(Mark, (i32, i32))>,
    /// Text being written: where, and what so far.
    text: Option<((i32, i32), String)>,
    actual_size: bool,
    flattening: bool,
    error: Option<String>,
}

impl Editor {
    fn push(&mut self, mark: Mark) {
        self.past.push(self.marks.clone());
        self.future.clear();
        self.marks.push(mark);
    }

    fn commit_text(&mut self) {
        if let Some(((x, y), text)) = self.text.take()
            && !text.trim().is_empty()
        {
            self.push(Mark {
                color: self.color,
                shape: MarkShape::Text {
                    x,
                    y,
                    text: text.trim().to_owned(),
                },
            });
        }
    }

    fn changed(&self) -> bool {
        self.marks != self.initial
            || self.drag.is_some()
            || self.text.as_ref().is_some_and(|(_, t)| !t.is_empty())
    }

    /// The pointer in the picture's pixels, kept inside it.
    fn image_point(&self, at: MarkPointer) -> Option<(i32, i32)> {
        let (width, height) = self.size?;
        if at.view_width == 0 || at.view_height == 0 {
            return None;
        }
        Some((
            scale(at.x, at.view_width, width),
            scale(at.y, at.view_height, height),
        ))
    }

    fn press(&mut self, at: MarkPointer) {
        let Some(point) = self.image_point(at) else {
            return;
        };
        let shape = match self.tool {
            MarkTool::Text => {
                self.commit_text();
                self.text = Some((point, String::new()));
                return;
            }
            MarkTool::Pen => MarkShape::Pen {
                points: vec![point],
            },
            MarkTool::Arrow => MarkShape::Arrow {
                from: point,
                to: point,
            },
            MarkTool::Rect => MarkShape::Rect {
                x: point.0,
                y: point.1,
                width: 0,
                height: 0,
            },
        };
        let mark = Mark {
            color: self.color,
            shape,
        };
        self.drag = Some((mark, (at.x, at.y)));
    }

    fn drag_to(&mut self, at: MarkPointer) {
        let Some(point) = self.image_point(at) else {
            return;
        };
        let start_image = self.drag.as_ref().and_then(|(_, start)| {
            self.image_point(MarkPointer {
                x: start.0,
                y: start.1,
                ..at
            })
        });
        let Some((mark, _)) = self.drag.as_mut() else {
            return;
        };
        match &mut mark.shape {
            MarkShape::Pen { points } => {
                if points.last() != Some(&point) {
                    points.push(point);
                }
            }
            MarkShape::Arrow { to, .. } => *to = point,
            MarkShape::Rect {
                x,
                y,
                width,
                height,
            } => {
                if let Some(start) = start_image {
                    *x = start.0.min(point.0);
                    *y = start.1.min(point.1);
                    *width = start.0.abs_diff(point.0);
                    *height = start.1.abs_diff(point.1);
                }
            }
            MarkShape::Text { .. } => {}
        }
    }

    /// Keep the dragged mark, unless the pointer barely moved: that is a click.
    fn release(&mut self, at: MarkPointer) {
        self.drag_to(at);
        let Some((mark, start)) = self.drag.take() else {
            return;
        };
        let view = |(x, y): (i32, i32)| (f64::from(x), f64::from(y));
        let spanned = BrowserViewRect::spanning(view(start), view((at.x, at.y)));
        let drawn = match &mark.shape {
            MarkShape::Rect { .. } => spanned.big_enough(),
            MarkShape::Pen { points } => points.len() > 1,
            _ => spanned.long_enough(),
        };
        if drawn {
            self.push(mark);
        }
    }
}

/// `at` of `view` points as a pixel of `image`, inside it.
#[expect(
    clippy::cast_possible_truncation,
    reason = "a pixel position, clamped to the image"
)]
fn scale(at: i32, view: u32, image: u32) -> i32 {
    (f64::from(at) / f64::from(view) * f64::from(image))
        .round()
        .clamp(0.0, f64::from(image)) as i32
}

/// The marks as an SVG `width` × `height`: stroke and text sizes follow the picture's.
fn svg(width: u32, height: u32, marks: &[&Mark]) -> String {
    let side = width.max(height);
    let stroke = (side / 300).max(3);
    let font = (side / 40).max(16);
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
         viewBox=\"0 0 {width} {height}\" fill=\"none\" stroke-width=\"{stroke}\" \
         stroke-linecap=\"round\" stroke-linejoin=\"round\">"
    );
    for mark in marks {
        let color = hex(mark.color);
        // Writing to a `String` cannot fail.
        let _ = match &mark.shape {
            MarkShape::Pen { points } => write!(out, "<polyline stroke=\"{color}\" points=\"")
                .and_then(|()| points.iter().try_for_each(|(x, y)| write!(out, "{x},{y} ")))
                .and_then(|()| write!(out, "\"/>")),
            MarkShape::Rect {
                x,
                y,
                width,
                height,
            } => write!(
                out,
                "<rect stroke=\"{color}\" x=\"{x}\" y=\"{y}\" width=\"{width}\" height=\"{height}\"/>"
            ),
            MarkShape::Arrow { from, to } => {
                let head = arrow_head(*from, *to, f64::from(stroke) * 5.0);
                let (x1, y1) = from;
                let (x2, y2) = to;
                write!(
                    out,
                    "<path stroke=\"{color}\" d=\"M{x1} {y1}L{x2} {y2}M{} {}L{x2} {y2}L{} {}\"/>",
                    head[0].0, head[0].1, head[1].0, head[1].1
                )
            }
            MarkShape::Text { x, y, text } => {
                let halo = if mark.color == MarkColor::Black {
                    "#ffffff"
                } else {
                    "#111111"
                };
                let baseline = i64::from(*y) + i64::from(font * 4 / 5);
                write!(
                    out,
                    "<text x=\"{x}\" y=\"{baseline}\" fill=\"{color}\" stroke=\"{halo}\" \
                     stroke-width=\"{}\" paint-order=\"stroke\" font-size=\"{font}\" \
                     font-weight=\"600\" font-family=\"-apple-system, system-ui, sans-serif\">{}</text>",
                    (font / 8).max(2),
                    escape(text)
                )
            }
        };
    }
    out.push_str("</svg>");
    out
}

/// The two ends of an arrow's head, `length` back from `to` at 30° either side.
#[expect(
    clippy::cast_possible_truncation,
    reason = "a pixel position near the image"
)]
fn arrow_head(from: (i32, i32), to: (i32, i32), length: f64) -> [(i32, i32); 2] {
    let back = f64::from(from.1 - to.1).atan2(f64::from(from.0 - to.0));
    [-0.5, 0.5].map(|turn: f64| {
        let angle = back + turn;
        (
            (f64::from(to.0) + length * angle.cos()).round() as i32,
            (f64::from(to.1) + length * angle.sin()).round() as i32,
        )
    })
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The image cache key of the original `id` as read for the editor: whole, never a scaled copy.
pub(crate) fn markup_key(id: AttachmentId) -> String {
    format!("markup-{id}")
}

/// `name` as the flattened copy is called: the same, as a PNG.
fn png_name(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    format!("{stem}.png")
}

impl ComposerScreen {
    /// The chip holding the attachment `id`, when it is an unsent picture that can be marked up.
    fn markable(&self, id: &str) -> Option<&DraftAttachment> {
        if self.sending.is_some() || self.read_only() || !self.online {
            return None;
        }
        self.attachments.iter().find(|a| {
            a.context.is_none()
                && a.mime.is_image()
                && a.uploaded().is_some_and(|own| own.to_string() == id)
        })
    }

    /// Whether the preview of the attachment `id` offers Mark up, and Revert to original.
    pub(crate) fn markup_offer(&self, id: &str) -> (bool, bool) {
        self.markable(id)
            .map_or((false, false), |chip| (true, chip.markup.is_some()))
    }

    pub(super) fn markup_input(&mut self, input: MarkupInput) -> Vec<Effect> {
        match input {
            MarkupInput::Start { attachment_id } => return self.start_markup(&attachment_id),
            MarkupInput::Revert { attachment_id } => {
                let Some(local) = self.markable(&attachment_id).map(|chip| chip.local) else {
                    return Vec::new();
                };
                return self.revert_markup(local);
            }
            MarkupInput::Done => return self.finish_markup(),
            MarkupInput::Flattened { png } => return self.markup_flattened(png),
            _ => {}
        }
        let Some(editor) = self.markup.as_mut() else {
            return Vec::new();
        };
        match input {
            MarkupInput::Cancel => self.markup = None,
            MarkupInput::Dismiss => {
                if editor.text.take().is_none() && !editor.changed() {
                    self.markup = None;
                }
            }
            MarkupInput::FlattenFailed { message } => {
                editor.flattening = false;
                editor.error = Some(format!("The marks could not be drawn: {message}"));
            }
            // Nothing is drawn or changed while the picture is being flattened.
            _ if editor.flattening => {}
            MarkupInput::ImageSize { width, height } => {
                editor.size = (width > 0 && height > 0).then_some((width, height));
            }
            MarkupInput::Tool(tool) => {
                editor.commit_text();
                editor.tool = tool;
            }
            MarkupInput::Color(color) => editor.color = color,
            MarkupInput::Press(at) => editor.press(at),
            MarkupInput::Move(at) => editor.drag_to(at),
            MarkupInput::Release(at) => editor.release(at),
            MarkupInput::Text(text) => {
                if let Some((_, held)) = editor.text.as_mut() {
                    *held = text;
                }
            }
            MarkupInput::CommitText => editor.commit_text(),
            MarkupInput::DiscardText => editor.text = None,
            MarkupInput::Undo => {
                if let Some(marks) = editor.past.pop() {
                    editor
                        .future
                        .push(std::mem::replace(&mut editor.marks, marks));
                }
            }
            MarkupInput::Redo => {
                if let Some(marks) = editor.future.pop() {
                    editor
                        .past
                        .push(std::mem::replace(&mut editor.marks, marks));
                }
            }
            MarkupInput::Clear => {
                editor.text = None;
                if !editor.marks.is_empty() {
                    editor.past.push(std::mem::take(&mut editor.marks));
                    editor.future.clear();
                }
            }
            MarkupInput::ActualSize(actual) => editor.actual_size = actual,
            MarkupInput::Start { .. }
            | MarkupInput::Revert { .. }
            | MarkupInput::Done
            | MarkupInput::Flattened { .. } => {}
        }
        Vec::new()
    }

    fn start_markup(&mut self, attachment_id: &str) -> Vec<Effect> {
        let Some(chip) = self.markable(attachment_id) else {
            return Vec::new();
        };
        let (original, marks) = chip.markup.as_ref().map_or_else(
            || {
                let original = DraftAttachment {
                    markup: None,
                    ..chip.clone()
                };
                (original, Vec::new())
            },
            |markup| (markup.original.clone(), markup.marks.clone()),
        );
        let Some(id) = original.uploaded() else {
            return Vec::new();
        };
        self.markup = Some(Editor {
            local: chip.local,
            original,
            ready: false,
            size: None,
            // Undo takes the chip's marks off one at a time.
            past: (0..marks.len()).map(|n| marks[..n].to_vec()).collect(),
            initial: marks.clone(),
            marks,
            future: Vec::new(),
            tool: MarkTool::default(),
            color: MarkColor::default(),
            drag: None,
            text: None,
            actual_size: false,
            flattening: false,
            error: None,
        });
        vec![Effect::LoadMarkupImage { id }]
    }

    /// The original was read into the image cache, or could not be.
    pub(super) fn markup_image_loaded(
        &mut self,
        id: AttachmentId,
        result: Result<(), ClientFailure>,
    ) {
        let Some(editor) = self
            .markup
            .as_mut()
            .filter(|editor| editor.original.uploaded() == Some(id))
        else {
            return;
        };
        match result {
            Ok(()) => editor.ready = true,
            Err(failure) => {
                editor.error = Some(
                    failure
                        .display()
                        .unwrap_or_else(|| "The image could not be loaded.".to_owned()),
                );
            }
        }
    }

    /// Put the chip `local`'s original back in its place.
    fn revert_markup(&mut self, local: u64) -> Vec<Effect> {
        let Some(chip) = self.attachments.iter_mut().find(|a| a.local == local) else {
            return Vec::new();
        };
        let Some(markup) = chip.markup.take() else {
            return Vec::new();
        };
        *chip = markup.original;
        self.attachment_error = None;
        // One read back with a saved draft has no thumbnail in the cache yet.
        match chip.uploaded() {
            Some(id) if chip.restored => vec![Effect::LoadAttachment { id }],
            _ => Vec::new(),
        }
    }

    fn finish_markup(&mut self) -> Vec<Effect> {
        let online = self.online;
        let Some(editor) = self.markup.as_mut() else {
            return Vec::new();
        };
        if !editor.ready || editor.size.is_none() || editor.flattening {
            return Vec::new();
        }
        editor.drag = None;
        editor.commit_text();
        if editor.marks == editor.initial {
            self.markup = None;
        } else if editor.marks.is_empty() {
            let local = editor.local;
            self.markup = None;
            return self.revert_markup(local);
        } else if online {
            editor.error = None;
            editor.flattening = true;
        } else {
            editor.error = Some(OFFLINE_REASON.to_owned());
        }
        Vec::new()
    }

    /// The flattened PNG takes the chip's place and uploads.
    fn markup_flattened(&mut self, png: Vec<u8>) -> Vec<Effect> {
        let others = self.image_count().saturating_sub(1);
        let Some(editor) = self.markup.as_mut().filter(|editor| editor.flattening) else {
            return Vec::new();
        };
        let Some(at) = self
            .attachments
            .iter()
            .position(|a| a.local == editor.local)
        else {
            self.markup = None;
            return Vec::new();
        };
        let checked = attachments::check(
            vec![FileInput {
                file_name: png_name(&editor.original.file_name),
                mime: AttachmentMime::Png.as_str().to_owned(),
                bytes: png,
            }],
            others,
        );
        let Some((mime, file)) = checked.accepted.into_iter().next() else {
            editor.flattening = false;
            editor.error = checked.error;
            return Vec::new();
        };
        // A new chip id, so no thumbnail cached for the old one is drawn for it.
        self.attachment_seq += 1;
        let local = self.attachment_seq;
        let mut previous = self.attachments[at].clone();
        if let Some(markup) = previous.markup.as_mut() {
            markup.previous = None;
        }
        self.attachments[at] = DraftAttachment {
            local,
            file_name: file.file_name.clone(),
            mime,
            byte_size: file.bytes.len() as u64,
            upload: Upload::InFlight,
            context: None,
            restored: false,
            markup: Some(Box::new(Markup {
                marks: std::mem::take(&mut editor.marks),
                original: editor.original.clone(),
                previous: Some(previous),
            })),
        };
        self.markup = None;
        self.attachment_error = None;
        vec![Effect::UploadAttachment {
            local,
            file_name: file.file_name,
            mime,
            bytes: file.bytes,
        }]
    }

    /// The upload of chip `local` settled. A marked-up copy that did not arrive gives its place
    /// back to the chip it replaced.
    pub(super) fn settle_markup(&mut self, local: u64) {
        let lists = std::iter::once(&mut self.attachments)
            .chain(self.stored_attachments.values_mut())
            .chain(self.new_attachments.values_mut());
        for chip in lists.flatten().filter(|chip| chip.local == local) {
            let Some(markup) = chip.markup.as_mut() else {
                continue;
            };
            let Some(previous) = markup.previous.take() else {
                continue;
            };
            if let Upload::Failed(why) = &chip.upload {
                self.attachment_error = Some(format!("The marks could not be saved: {why}"));
                *chip = previous;
            }
        }
    }

    pub(crate) fn markup_view(&self) -> Option<MarkupView> {
        let editor = self.markup.as_ref()?;
        if !self.attachments.iter().any(|a| a.local == editor.local) {
            return None;
        }
        let shown: Vec<&Mark> = editor
            .marks
            .iter()
            .chain(editor.drag.as_ref().map(|(mark, _)| mark))
            .collect();
        let id = editor.original.uploaded()?;
        Some(MarkupView {
            image_key: markup_key(id),
            file_name: editor.original.file_name.clone(),
            loading: !editor.ready && editor.error.is_none(),
            width: editor.size.map_or(0, |(width, _)| width),
            height: editor.size.map_or(0, |(_, height)| height),
            svg: editor
                .size
                .map(|(width, height)| svg(width, height, &shown))
                .unwrap_or_default(),
            tool: editor.tool,
            colors: COLORS
                .into_iter()
                .map(|color| MarkColorView {
                    color,
                    label: color_name(color).to_owned(),
                    hex: hex(color).to_owned(),
                    selected: color == editor.color,
                })
                .collect(),
            can_undo: !editor.past.is_empty(),
            can_redo: !editor.future.is_empty(),
            can_clear: !editor.marks.is_empty(),
            can_finish: editor.ready && editor.size.is_some() && !editor.flattening,
            actual_size: editor.actual_size,
            flatten: editor.flattening,
            text: editor.text.as_ref().and_then(|((x, y), text)| {
                let (width, height) = editor.size?;
                let part = |at: i32, of: u32| u32::try_from(at).unwrap_or(0) * 1000 / of.max(1);
                Some(MarkTextView {
                    left: part(*x, width),
                    top: part(*y, height),
                    text: text.clone(),
                })
            }),
            error: editor.error.clone(),
        })
    }
}

#[cfg(test)]
mod tests;
