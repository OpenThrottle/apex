//! A table as text whose columns line up in a fixed-width font, for chat apps that do not draw
//! Markdown tables.

use unicode_width::UnicodeWidthStr;

use crate::ast::{ColumnAlignment, TableRow};
use crate::plain::inlines_text;

/// The space between two columns.
const GAP: &str = "  ";

/// The table as plain text: cells padded to their column's display width (wide characters and
/// emoji count as two), placed by the column's alignment, with a rule under the header. Inline
/// formatting is dropped and a link keeps its text. Lines have no trailing spaces.
pub fn to_aligned_text(
    alignments: &[ColumnAlignment],
    header: &TableRow,
    rows: &[TableRow],
) -> String {
    let cells: Vec<Vec<String>> = std::iter::once(header)
        .chain(rows)
        .map(|row| row.cells.iter().map(|c| cell_text(&c.content)).collect())
        .collect();
    let columns = cells.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns)
        .map(|column| {
            cells
                .iter()
                .filter_map(|row| row.get(column))
                .map(|cell| cell.width())
                .max()
                .unwrap_or(0)
                .max(1)
        })
        .collect();
    let line = |row: &[String]| {
        let padded: Vec<String> = widths
            .iter()
            .enumerate()
            .map(|(column, width)| {
                let text = row.get(column).map_or("", String::as_str);
                let spare = width.saturating_sub(text.width());
                let before = match alignments.get(column) {
                    Some(ColumnAlignment::Right) => spare,
                    Some(ColumnAlignment::Center) => spare / 2,
                    _ => 0,
                };
                format!("{}{text}{}", " ".repeat(before), " ".repeat(spare - before))
            })
            .collect();
        padded.join(GAP).trim_end().to_owned()
    };
    let rule: Vec<String> = widths.iter().map(|width| "-".repeat(*width)).collect();
    let mut lines = Vec::with_capacity(cells.len() + 1);
    for (index, row) in cells.iter().enumerate() {
        lines.push(line(row));
        if index == 0 {
            lines.push(rule.join(GAP));
        }
    }
    lines.join("\n")
}

/// A cell on one line: a tab or a line break would move the columns after it.
fn cell_text(content: &[crate::ast::Inline]) -> String {
    let mut text = String::new();
    inlines_text(content, &mut text);
    let text = text.replace(char::is_control, " ");
    text.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Block;

    fn aligned(markdown: &str) -> String {
        match crate::parse(markdown).blocks.first() {
            Some(Block::Table {
                alignments,
                header,
                rows,
            }) => to_aligned_text(alignments, header, rows),
            other => panic!("not a table: {other:?}"),
        }
    }

    #[test]
    fn columns_follow_their_alignment() {
        assert_eq!(
            aligned("| l | c | r |\n|:--|:-:|--:|\n| alpha | mid | 1000 |\n| b | x | 7 |\n"),
            "l       c      r\n\
             -----  ---  ----\n\
             alpha  mid  1000\n\
             b       x      7"
        );
    }

    #[test]
    fn wide_characters_and_emoji_keep_columns_straight() {
        let text = aligned(
            "| Name | State | N |\n|---|:-:|--:|\n| 部分出力 | ✅ | 1 |\n\
             | 👩‍💻 dev | ⚠️ | 22 |\n| 🇫🇷 café | ok | 333 |\n",
        );
        assert_eq!(
            text,
            "Name      State    N\n\
             --------  -----  ---\n\
             部分出力   ✅      1\n\
             👩‍💻 dev     ⚠️     22\n\
             🇫🇷 café    ok    333"
        );
        // Every line with a last cell ends at the same display column.
        for line in text.lines() {
            assert_eq!(line.width(), 20, "{line:?}");
        }
    }

    #[test]
    fn formatting_becomes_plain_text_and_a_link_keeps_its_text() {
        assert_eq!(
            aligned(
                "| a | b |\n|---|---|\n| **bold** `code` ~~gone~~ | [docs](https://example.com) |\n| | *x* |\n"
            ),
            "a               b\n\
             --------------  ----\n\
             bold code gone  docs\n\
             \x20               x"
        );
    }
}
