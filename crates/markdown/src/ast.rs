//! The owned Markdown tree. Plain data: no lifetimes, no parser types, no UI framework types, so it
//! crosses the FFI and the wire unchanged.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

/// A parsed Markdown document: a sequence of blocks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub blocks: Vec<Block>,
    /// The Markdown this was parsed from, when it may hold math ([`crate::parse_for_view`]): what a
    /// view that typesets math parses again ([`Document::with_math`]). `blocks` never hold math then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub math_source: Option<String>,
}

impl Document {
    /// True when the document has nothing to render.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// The document with its math as [`Inline::Math`] and [`Block::Math`]. Itself when it has none.
    pub fn with_math(&self) -> Cow<'_, Self> {
        self.math_source
            .as_deref()
            .map_or(Cow::Borrowed(self), |source| {
                Cow::Owned(crate::parse_with_math(source))
            })
    }

    /// The ids of every [`Inline::Reference`] in the document, in order of appearance, each once.
    pub fn reference_ids(&self) -> Vec<&str> {
        let mut ids = Vec::new();
        self.blocks.iter().for_each(|b| block_refs(b, &mut ids));
        ids
    }
}

fn block_refs<'a>(block: &'a Block, ids: &mut Vec<&'a str>) {
    match block {
        Block::Heading { content, .. } | Block::Paragraph { content } => inline_refs(content, ids),
        Block::List { items, .. } => items
            .iter()
            .flat_map(|item| item.blocks.iter())
            .for_each(|b| block_refs(b, ids)),
        Block::Quote { blocks } => blocks.iter().for_each(|b| block_refs(b, ids)),
        Block::Table { header, rows, .. } => std::iter::once(header)
            .chain(rows)
            .flat_map(|row| row.cells.iter())
            .for_each(|cell| inline_refs(&cell.content, ids)),
        Block::Collapsible { summary, children } => {
            inline_refs(summary, ids);
            children.iter().for_each(|b| block_refs(b, ids));
        }
        Block::Code { .. } | Block::Math { .. } | Block::Rule => {}
    }
}

fn inline_refs<'a>(inlines: &'a [Inline], ids: &mut Vec<&'a str>) {
    for inline in inlines {
        match inline {
            Inline::Reference { id, .. } => {
                if !ids.contains(&id.as_str()) {
                    ids.push(id);
                }
            }
            Inline::Emphasis { content }
            | Inline::Strong { content }
            | Inline::Strikethrough { content }
            | Inline::Link { content, .. } => inline_refs(content, ids),
            Inline::Text { .. }
            | Inline::Code { .. }
            | Inline::Math { .. }
            | Inline::SoftBreak
            | Inline::HardBreak => {}
        }
    }
}

/// A block-level element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    /// `# Title`. `level` is always 1 to 6.
    Heading {
        level: u8,
        content: Vec<Inline>,
    },
    Paragraph {
        content: Vec<Inline>,
    },
    /// A bullet list when `start` is `None`, otherwise an ordered list numbered from `start`.
    /// A tight list has no blank lines between its items, so renderers can space it closer.
    List {
        start: Option<u64>,
        tight: bool,
        items: Vec<ListItem>,
    },
    Quote {
        blocks: Vec<Block>,
    },
    /// A fenced or indented code block. `language` is the first word of the fence's info string.
    Code {
        language: Option<String>,
        text: String,
    },
    Table {
        alignments: Vec<ColumnAlignment>,
        header: TableRow,
        rows: Vec<TableRow>,
    },
    /// A section that folds: Linear's `+++ Title` ... `+++` or GitHub's `<details>`. `summary` is the
    /// always-visible title line; `children` is the Markdown inside. A renderer that cannot fold
    /// draws the summary as a bold line followed by the children.
    Collapsible {
        summary: Vec<Inline>,
        children: Vec<Block>,
    },
    /// Display math: `$$…$$`, `\[…\]` or a fenced `math` block. Only from [`crate::parse_with_math`].
    /// `tex` is the raw TeX; `source` is it as written, delimiters and all, which is what a copy gets.
    Math {
        tex: String,
        source: String,
    },
    /// A thematic break (`---`).
    Rule,
}

/// One list item. `checked` is `Some` for a task-list item (`- [ ]` or `- [x]`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListItem {
    pub checked: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableRow {
    pub cells: Vec<TableCell>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableCell {
    pub content: Vec<Inline>,
}

/// A table column's alignment, from its delimiter row (`:--`, `:-:`, `--:`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnAlignment {
    #[default]
    None,
    Left,
    Center,
    Right,
}

/// An inline element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Inline {
    Text {
        text: String,
    },
    Emphasis {
        content: Vec<Inline>,
    },
    Strong {
        content: Vec<Inline>,
    },
    Strikethrough {
        content: Vec<Inline>,
    },
    Code {
        text: String,
    },
    /// A link, an autolink, a linkified bare URL, or an image (images render as links). `url` is
    /// kept as written: check [`crate::is_safe_link`] before opening it.
    Link {
        url: String,
        title: Option<String>,
        content: Vec<Inline>,
    },
    /// A plan or task id written in the text: a bare UUID, or an inline code span that is only a
    /// UUID (`code` is then true, so it keeps the code styling). `id` is the UUID in lower case;
    /// `text` is how it was written. Which item it names, if any, is for the app to resolve: until
    /// then a renderer draws `text` as it would plain text or code.
    Reference {
        id: String,
        text: String,
        code: bool,
    },
    /// Inline math: `$…$` or `\(…\)`, and display math where no block fits (a table cell, a heading).
    /// The fields are those of [`Block::Math`].
    Math {
        tex: String,
        source: String,
    },
    /// A line break in the source that renders as a space.
    SoftBreak,
    /// A line break that renders as one.
    HardBreak,
}
