//! pulldown-cmark's event stream folded into the owned tree.
//!
//! Each `Start` this module understands pushes exactly one [`Frame`] and its `End` pops one, so a
//! frame is finished by what it is, not by which end tag closed it. Tags it does not understand
//! push nothing, and their content flows into the enclosing frame as text. Nothing here can panic.
//!
//! Nesting is capped ([`MAX_BLOCK_DEPTH`], [`MAX_INLINE_DEPTH`]): a quote, list or span past the
//! cap becomes a transparent frame whose content joins its parent. Five thousand `> ` would
//! otherwise build a tree that overflows every recursive consumer (serde, Swift, the renderers).

use pulldown_cmark::{
    Alignment as CmarkAlignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};

use crate::ast::{Block, ColumnAlignment, Document, Inline, ListItem, TableCell, TableRow};
use crate::collapsible;
use crate::linkify::linkify_document;
use crate::math;

/// The deepest quotes and lists nest. Real descriptions stay under 5.
pub const MAX_BLOCK_DEPTH: usize = 12;
/// The deepest emphasis, strong, strikethrough and links nest.
pub const MAX_INLINE_DEPTH: usize = 8;

/// Parses Markdown into a [`Document`]. Never fails: anything unsupported degrades to text.
pub fn parse(markdown: &str) -> Document {
    parse_document(markdown, false)
}

/// [`parse`], for a document a view draws: one that may hold math keeps its source, so a view that
/// typesets math can have it ([`Document::with_math`]).
pub fn parse_for_view(markdown: &str) -> Document {
    Document {
        math_source: math::may_hold(markdown).then(|| markdown.to_owned()),
        ..parse(markdown)
    }
}

/// [`parse`], with math as [`Inline::Math`] and [`Block::Math`] (see [`crate::math`]).
pub fn parse_with_math(markdown: &str) -> Document {
    parse_document(markdown, true)
}

fn parse_document(markdown: &str, math: bool) -> Document {
    let mut doc = Document {
        blocks: parse_blocks(markdown, 0, math),
        math_source: None,
    };
    linkify_document(&mut doc);
    doc
}

/// Blocks of `markdown`, with collapsible sections (see [`crate::collapsible`]) cut out and their
/// content parsed in turn, `depth` sections deep.
fn parse_blocks(markdown: &str, depth: usize, math: bool) -> Vec<Block> {
    if depth >= collapsible::MAX_DEPTH || !markdown.contains("+++") && !markdown.contains('<') {
        return parse_plain(markdown, math);
    }
    let mut blocks = Vec::new();
    for piece in collapsible::split(markdown) {
        match piece {
            collapsible::Piece::Text(text) => blocks.extend(parse_plain(text, math)),
            collapsible::Piece::Section { title, body } => {
                let summary = collapsible::title_inlines(&title, |t| {
                    match parse_plain(t, math).into_iter().next() {
                        Some(Block::Paragraph { content }) => content,
                        _ => vec![Inline::Text { text: t.to_owned() }],
                    }
                });
                blocks.push(Block::Collapsible {
                    summary,
                    children: parse_blocks(&body, depth + 1, math),
                });
            }
        }
    }
    blocks
}

fn parse_plain(markdown: &str, math: bool) -> Vec<Block> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH;
    if !math {
        let mut builder = Builder::default();
        for event in Parser::new_ext(markdown, options) {
            builder.event(event);
        }
        return builder.finish().blocks;
    }
    let extracted = math::extract(markdown, options);
    let (text, formulas) = extracted
        .as_ref()
        .map_or((markdown, &[][..]), |(text, formulas)| {
            (text.as_str(), formulas.as_slice())
        });
    let mut builder = Builder::default();
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        if matches!(event, Event::Start(Tag::CodeBlock(_))) {
            builder.closed_fence = math::fence_is_closed(&text[range]);
        }
        builder.event(event);
    }
    math::place(builder.finish().blocks, formulas)
}

/// Blocks, plus inline content that arrived directly in the container (a tight list item's text
/// has no paragraph around it) and becomes a paragraph when the next block starts.
#[derive(Default)]
struct Blocks {
    blocks: Vec<Block>,
    pending: Vec<Inline>,
}

impl Blocks {
    fn flush(&mut self) {
        if !self.pending.is_empty() {
            let content = std::mem::take(&mut self.pending);
            self.blocks.push(Block::Paragraph { content });
        }
    }

    fn into_blocks(mut self) -> Vec<Block> {
        self.flush();
        self.blocks
    }
}

#[derive(Clone, Copy)]
enum Span {
    Emphasis,
    Strong,
    Strikethrough,
}

enum Frame {
    Root(Blocks),
    Quote(Blocks),
    Item {
        checked: Option<bool>,
        body: Blocks,
    },
    List {
        start: Option<u64>,
        tight: bool,
        items: Vec<ListItem>,
    },
    Paragraph(Vec<Inline>),
    Heading {
        level: u8,
        content: Vec<Inline>,
    },
    Span(Span, Vec<Inline>),
    Link {
        url: String,
        title: Option<String>,
        content: Vec<Inline>,
    },
    Code {
        language: Option<String>,
        text: String,
        /// A fenced `math` block, when math is wanted.
        math: bool,
    },
    Html(String),
    Table {
        alignments: Vec<ColumnAlignment>,
        header: Option<TableRow>,
        rows: Vec<TableRow>,
    },
    Row {
        header: bool,
        cells: Vec<TableCell>,
    },
    Cell(Vec<Inline>),
    /// A quote, list, item or span past the nesting cap: its content joins the parent.
    Transparent,
}

/// What a finished frame hands to its parent.
enum Finished {
    Block(Block),
    Inline(Inline),
    Item(ListItem),
    Row { header: bool, row: TableRow },
    Cell(TableCell),
    Blocks(Vec<Block>),
}

struct Builder {
    stack: Vec<Frame>,
    /// Math is wanted, and the code block starting now has its closing fence.
    closed_fence: bool,
}

impl Default for Builder {
    fn default() -> Self {
        Self {
            stack: vec![Frame::Root(Blocks::default())],
            closed_fence: false,
        }
    }
}

impl Builder {
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(end) => {
                if closes_frame(end) {
                    self.close();
                }
            }
            Event::Text(text) => self.text(&text),
            Event::Code(text) => self.inline(Inline::Code {
                text: text.into_string(),
            }),
            Event::Html(html) | Event::InlineHtml(html) => self.text(&html),
            Event::InlineMath(math) => self.text(&format!("${math}$")),
            Event::DisplayMath(math) => self.text(&format!("$${math}$$")),
            Event::FootnoteReference(label) => self.text(&format!("[^{label}]")),
            Event::SoftBreak => self.inline(Inline::SoftBreak),
            Event::HardBreak => self.inline(Inline::HardBreak),
            Event::Rule => self.block(Block::Rule),
            Event::TaskListMarker(checked) => self.task_marker(checked),
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        let too_deep_block = self.depth(is_block_nesting) >= MAX_BLOCK_DEPTH;
        let too_deep_inline = self.depth(is_inline_nesting) >= MAX_INLINE_DEPTH;
        let frame = match tag {
            Tag::BlockQuote(_) | Tag::List(_) if too_deep_block => Frame::Transparent,
            // An item under a flattened list is flattened too.
            Tag::Item if matches!(self.stack.last(), Some(Frame::Transparent)) => {
                Frame::Transparent
            }
            Tag::Emphasis
            | Tag::Strong
            | Tag::Strikethrough
            | Tag::Link { .. }
            | Tag::Image { .. }
                if too_deep_inline =>
            {
                Frame::Transparent
            }
            // A link or image inside a link (`[![badge](img)](url)`) joins the outer link's text:
            // a link inside a link cannot be clicked on its own.
            Tag::Link { .. } | Tag::Image { .. } if self.in_link() => Frame::Transparent,
            Tag::Paragraph => {
                self.mark_loose();
                Frame::Paragraph(Vec::new())
            }
            Tag::Heading { level, .. } => Frame::Heading {
                level: heading_level(level),
                content: Vec::new(),
            },
            Tag::BlockQuote(_) => Frame::Quote(Blocks::default()),
            Tag::CodeBlock(kind) => Frame::Code {
                math: self.closed_fence
                    && matches!(&kind, CodeBlockKind::Fenced(info) if info.split_whitespace().next() == Some("math")),
                language: match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .map(str::to_owned)
                        .filter(|l| !l.is_empty()),
                    CodeBlockKind::Indented => None,
                },
                text: String::new(),
            },
            Tag::HtmlBlock => Frame::Html(String::new()),
            Tag::List(start) => Frame::List {
                start,
                tight: true,
                items: Vec::new(),
            },
            Tag::Item => Frame::Item {
                checked: None,
                body: Blocks::default(),
            },
            Tag::Table(alignments) => Frame::Table {
                alignments: alignments.into_iter().map(alignment).collect(),
                header: None,
                rows: Vec::new(),
            },
            Tag::TableHead => Frame::Row {
                header: true,
                cells: Vec::new(),
            },
            Tag::TableRow => Frame::Row {
                header: false,
                cells: Vec::new(),
            },
            Tag::TableCell => Frame::Cell(Vec::new()),
            Tag::Emphasis => Frame::Span(Span::Emphasis, Vec::new()),
            Tag::Strong => Frame::Span(Span::Strong, Vec::new()),
            Tag::Strikethrough => Frame::Span(Span::Strikethrough, Vec::new()),
            Tag::Link {
                dest_url, title, ..
            }
            | Tag::Image {
                dest_url, title, ..
            } => Frame::Link {
                url: dest_url.into_string(),
                title: Some(title.into_string()).filter(|t| !t.is_empty()),
                content: Vec::new(),
            },
            // Not enabled (ADR-23); if one ever arrives its content flows into the parent.
            Tag::FootnoteDefinition(_)
            | Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::Superscript
            | Tag::Subscript
            | Tag::MetadataBlock(_) => return,
        };
        self.stack.push(frame);
    }

    /// Pops the top frame and hands it to its parent. The root is never popped.
    fn close(&mut self) {
        if self.stack.len() <= 1 {
            return;
        }
        if let Some(frame) = self.stack.pop()
            && let Some(done) = finish(frame)
        {
            self.attach(done);
        }
    }

    fn finish(mut self) -> Document {
        while self.stack.len() > 1 {
            self.close();
        }
        match self.stack.pop() {
            Some(Frame::Root(root)) => Document {
                blocks: root.into_blocks(),
                math_source: None,
            },
            _ => Document::default(),
        }
    }

    fn attach(&mut self, done: Finished) {
        match done {
            Finished::Block(block) => self.block(block),
            Finished::Inline(inline) => self.inline(inline),
            Finished::Blocks(blocks) => blocks.into_iter().for_each(|b| self.block(b)),
            Finished::Item(item) => match self.stack.last_mut() {
                Some(Frame::List { items, .. }) => items.push(item),
                _ => item.blocks.into_iter().for_each(|b| self.block(b)),
            },
            Finished::Row { header, row } => match self.stack.last_mut() {
                Some(Frame::Table {
                    header: table_header,
                    rows,
                    ..
                }) => {
                    if header && table_header.is_none() {
                        *table_header = Some(row);
                    } else {
                        rows.push(row);
                    }
                }
                _ => row
                    .cells
                    .into_iter()
                    .flat_map(|c| c.content)
                    .for_each(|i| self.inline(i)),
            },
            Finished::Cell(cell) => match self.stack.last_mut() {
                Some(Frame::Row { cells, .. }) => cells.push(cell),
                _ => cell.content.into_iter().for_each(|i| self.inline(i)),
            },
        }
    }

    fn text(&mut self, text: &str) {
        match self.stack.last_mut() {
            Some(Frame::Code { text: code, .. }) => code.push_str(text),
            Some(Frame::Html(html)) => html.push_str(text),
            _ => self.inline(Inline::Text {
                text: text.to_owned(),
            }),
        }
    }

    fn inline(&mut self, inline: Inline) {
        let Some(top) = self
            .stack
            .iter_mut()
            .rev()
            .find(|f| !matches!(f, Frame::Transparent))
        else {
            return;
        };
        let target = match top {
            Frame::Root(b) | Frame::Quote(b) | Frame::Item { body: b, .. } => &mut b.pending,
            Frame::Paragraph(content)
            | Frame::Heading { content, .. }
            | Frame::Span(_, content)
            | Frame::Link { content, .. }
            | Frame::Cell(content) => content,
            Frame::Code { text, .. } | Frame::Html(text) => {
                text.push_str(&inline_source(&inline));
                return;
            }
            // Inline content between table rows or list items cannot occur in pulldown-cmark's
            // output; keep it rather than lose it, as a cell or an item of its own.
            Frame::Row { cells, .. } => {
                cells.push(TableCell {
                    content: vec![inline],
                });
                return;
            }
            Frame::Table { rows, .. } => {
                rows.push(TableRow {
                    cells: vec![TableCell {
                        content: vec![inline],
                    }],
                });
                return;
            }
            Frame::Transparent => return,
            Frame::List { items, .. } => {
                items.push(ListItem {
                    checked: None,
                    blocks: vec![Block::Paragraph {
                        content: vec![inline],
                    }],
                });
                return;
            }
        };
        push_merged(target, inline);
    }

    fn block(&mut self, block: Block) {
        // A block always lands in the nearest block container, even if an inline frame is open
        // above it (which pulldown-cmark does not produce).
        let container = self.stack.iter_mut().rev().find_map(|frame| match frame {
            Frame::Root(b) | Frame::Quote(b) | Frame::Item { body: b, .. } => Some(b),
            _ => None,
        });
        if let Some(container) = container {
            container.flush();
            container.blocks.push(block);
        }
    }

    fn task_marker(&mut self, value: bool) {
        // The innermost item, unless that item was flattened.
        let item = self
            .stack
            .iter_mut()
            .rev()
            .find(|f| matches!(f, Frame::Item { .. } | Frame::Transparent))
            .and_then(|frame| match frame {
                Frame::Item { checked, .. } => Some(checked),
                _ => None,
            });
        match item {
            Some(checked) => *checked = Some(value),
            None => self.text(if value { "[x] " } else { "[ ] " }),
        }
    }

    fn in_link(&self) -> bool {
        self.stack.iter().any(|f| matches!(f, Frame::Link { .. }))
    }

    fn depth(&self, counts: fn(&Frame) -> bool) -> usize {
        self.stack.iter().filter(|f| counts(f)).count()
    }

    /// A paragraph directly inside a list item makes the list loose.
    fn mark_loose(&mut self) {
        let n = self.stack.len();
        if n >= 2
            && matches!(self.stack[n - 1], Frame::Item { .. })
            && let Frame::List { tight, .. } = &mut self.stack[n - 2]
        {
            *tight = false;
        }
    }
}

fn finish(frame: Frame) -> Option<Finished> {
    Some(match frame {
        Frame::Root(blocks) => Finished::Blocks(blocks.into_blocks()),
        Frame::Quote(body) => Finished::Block(Block::Quote {
            blocks: body.into_blocks(),
        }),
        Frame::Item { checked, body } => Finished::Item(ListItem {
            checked,
            blocks: body.into_blocks(),
        }),
        Frame::List {
            start,
            tight,
            items,
        } => Finished::Block(Block::List {
            start,
            tight,
            items,
        }),
        Frame::Paragraph(content) => {
            if content.is_empty() {
                return None;
            }
            Finished::Block(Block::Paragraph { content })
        }
        Frame::Heading { level, content } => Finished::Block(Block::Heading { level, content }),
        Frame::Span(kind, content) => {
            if content.is_empty() {
                return None;
            }
            Finished::Inline(match kind {
                Span::Emphasis => Inline::Emphasis { content },
                Span::Strong => Inline::Strong { content },
                Span::Strikethrough => Inline::Strikethrough { content },
            })
        }
        Frame::Link {
            url,
            title,
            content,
        } => {
            let content = if content.is_empty() {
                vec![Inline::Text { text: url.clone() }]
            } else {
                content
            };
            Finished::Inline(Inline::Link {
                url,
                title,
                content,
            })
        }
        Frame::Code {
            language,
            mut text,
            math,
        } => {
            if text.ends_with('\n') {
                text.pop();
            }
            if math && !text.trim().is_empty() {
                return Some(Finished::Block(Block::Math {
                    source: format!("$$\n{text}\n$$"),
                    tex: text,
                }));
            }
            Finished::Block(Block::Code { language, text })
        }
        Frame::Html(html) => {
            let mut content = Vec::new();
            for (i, line) in html.trim_end_matches('\n').lines().enumerate() {
                if i > 0 {
                    content.push(Inline::HardBreak);
                }
                if !line.is_empty() {
                    content.push(Inline::Text {
                        text: line.to_owned(),
                    });
                }
            }
            if content.is_empty() {
                return None;
            }
            Finished::Block(Block::Paragraph { content })
        }
        Frame::Table {
            alignments,
            header,
            rows,
        } => Finished::Block(Block::Table {
            alignments,
            header: header.unwrap_or_default(),
            rows,
        }),
        Frame::Row { header, cells } => Finished::Row {
            header,
            row: TableRow { cells },
        },
        Frame::Cell(content) => Finished::Cell(TableCell { content }),
        Frame::Transparent => return None,
    })
}

fn is_block_nesting(frame: &Frame) -> bool {
    matches!(frame, Frame::Quote(_) | Frame::List { .. })
}

fn is_inline_nesting(frame: &Frame) -> bool {
    matches!(frame, Frame::Span(..) | Frame::Link { .. })
}

/// Whether an end tag pops a frame. Must mirror [`Builder::start`]: every tag that pushes a frame
/// closes one, and the tags `start` ignores close nothing.
fn closes_frame(end: TagEnd) -> bool {
    !matches!(
        end,
        TagEnd::FootnoteDefinition
            | TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition
            | TagEnd::Superscript
            | TagEnd::Subscript
            | TagEnd::MetadataBlock(_)
    )
}

fn push_merged(target: &mut Vec<Inline>, inline: Inline) {
    if let Inline::Text { text } = &inline
        && let Some(Inline::Text { text: last }) = target.last_mut()
    {
        last.push_str(text);
        return;
    }
    target.push(inline);
}

/// The literal text an inline stands for, used where only text can go.
fn inline_source(inline: &Inline) -> String {
    match inline {
        Inline::Text { text }
        | Inline::Code { text }
        | Inline::Reference { text, .. }
        | Inline::Math { source: text, .. } => text.clone(),
        Inline::Emphasis { content }
        | Inline::Strong { content }
        | Inline::Strikethrough { content }
        | Inline::Link { content, .. } => content.iter().map(inline_source).collect(),
        Inline::SoftBreak | Inline::HardBreak => "\n".to_owned(),
    }
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn alignment(alignment: CmarkAlignment) -> ColumnAlignment {
    match alignment {
        CmarkAlignment::None => ColumnAlignment::None,
        CmarkAlignment::Left => ColumnAlignment::Left,
        CmarkAlignment::Center => ColumnAlignment::Center,
        CmarkAlignment::Right => ColumnAlignment::Right,
    }
}
