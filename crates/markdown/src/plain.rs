//! Plain text from a [`Document`], for search snippets and full-text indexing.

use crate::ast::{Block, Document, Inline};

/// The document's text without markup: one line per paragraph, heading, list item, table row or
/// code line. Link text is kept and link URLs are dropped; soft breaks become spaces.
pub fn to_plain_text(doc: &Document) -> String {
    let mut out = String::new();
    doc.blocks.iter().for_each(|b| block_text(b, &mut out));
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
    out
}

fn block_text(block: &Block, out: &mut String) {
    match block {
        Block::Heading { content, .. } | Block::Paragraph { content } => {
            inlines_text(content, out);
            out.push('\n');
        }
        Block::List { items, .. } => items
            .iter()
            .flat_map(|item| item.blocks.iter())
            .for_each(|b| block_text(b, out)),
        Block::Quote { blocks } => blocks.iter().for_each(|b| block_text(b, out)),
        Block::Collapsible { summary, children } => {
            inlines_text(summary, out);
            out.push('\n');
            children.iter().for_each(|b| block_text(b, out));
        }
        Block::Code { text, .. } => {
            out.push_str(text);
            out.push('\n');
        }
        Block::Table { header, rows, .. } => {
            for row in std::iter::once(header).chain(rows) {
                for (i, cell) in row.cells.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    inlines_text(&cell.content, out);
                }
                out.push('\n');
            }
        }
        Block::Rule => {}
    }
}

fn inlines_text(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text { text } | Inline::Code { text } | Inline::Reference { text, .. } => {
                out.push_str(text)
            }
            Inline::Emphasis { content }
            | Inline::Strong { content }
            | Inline::Strikethrough { content }
            | Inline::Link { content, .. } => inlines_text(content, out),
            Inline::SoftBreak => out.push(' '),
            Inline::HardBreak => out.push('\n'),
        }
    }
}
