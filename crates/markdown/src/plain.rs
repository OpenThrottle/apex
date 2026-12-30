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

/// The document as it is read aloud, on one line: the markup dropped as [`to_plain_text`] does,
/// each line ended as a sentence, and a code block or a table named instead of read.
pub fn to_spoken_text(doc: &Document) -> String {
    let mut lines = Vec::new();
    doc.blocks.iter().for_each(|b| spoken_block(b, &mut lines));
    lines.join(" ")
}

fn spoken_line(mut line: String, lines: &mut Vec<String>) {
    line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return;
    }
    if !line.ends_with(['.', '!', '?', ':', ';', ',', '\u{2026}']) {
        line.push('.');
    }
    lines.push(line);
}

fn spoken_block(block: &Block, lines: &mut Vec<String>) {
    let mut line = String::new();
    match block {
        Block::Heading { content, .. } | Block::Paragraph { content } => {
            inlines_text(content, &mut line);
        }
        Block::List { items, .. } => items
            .iter()
            .flat_map(|item| item.blocks.iter())
            .for_each(|b| spoken_block(b, lines)),
        Block::Quote { blocks } => blocks.iter().for_each(|b| spoken_block(b, lines)),
        Block::Collapsible { summary, children } => {
            inlines_text(summary, &mut line);
            spoken_line(std::mem::take(&mut line), lines);
            children.iter().for_each(|b| spoken_block(b, lines));
        }
        Block::Code { .. } => line.push_str("Code block"),
        Block::Math { tex, .. } => line.push_str(tex),
        Block::Table { rows, .. } => {
            let plural = if rows.len() == 1 { "" } else { "s" };
            line = format!("Table with {} row{plural}", rows.len());
        }
        Block::Rule => {}
    }
    spoken_line(line, lines);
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
        Block::Code { text, .. } | Block::Math { source: text, .. } => {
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

pub(crate) fn inlines_text(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text { text }
            | Inline::Code { text }
            | Inline::Reference { text, .. }
            | Inline::Math { source: text, .. } => out.push_str(text),
            Inline::Emphasis { content }
            | Inline::Strong { content }
            | Inline::Strikethrough { content }
            | Inline::Link { content, .. } => inlines_text(content, out),
            Inline::SoftBreak => out.push(' '),
            Inline::HardBreak => out.push('\n'),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_text_drops_markup_and_names_code_and_tables() {
        let doc = crate::parse(
            "# Done\n\nI changed **two** `files`, see [the docs](https://example.com)\n\n- one\n- two\n\n```rust\nfn main() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n",
        );
        assert_eq!(
            to_spoken_text(&doc),
            "Done. I changed two files, see the docs. one. two. Code block. Table with 1 row."
        );
    }
}
