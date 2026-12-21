//! Comma- or tab-separated text as rows (RFC 4180: quoted fields, doubled quotes, line breaks
//! inside quotes). Lenient: a stray quote is text, and an unclosed one runs to the end.

/// The rows of a table and what was left out of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    /// The first row is the header. Every row has the same number of cells.
    pub rows: Vec<Vec<String>>,
    /// Rows past the limit were left out.
    pub more_rows: bool,
    /// Columns past the limit were left out.
    pub more_columns: bool,
}

/// The most characters of one cell kept.
const MAX_CELL_CHARS: usize = 500;

/// `text` split at `delimiter`, keeping at most `max_rows` rows of `max_columns` cells.
#[must_use]
pub fn parse(text: &str, delimiter: char, max_rows: usize, max_columns: usize) -> Table {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut table = Table::default();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut cell_chars = 0;
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let mut pending = false;
    while let Some(c) = chars.next() {
        pending = true;
        let literal = if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    Some('"')
                } else {
                    quoted = false;
                    None
                }
            } else {
                Some(c)
            }
        } else if c == '"' && cell.is_empty() {
            quoted = true;
            None
        } else if c == delimiter {
            push_cell(&mut table, &mut row, &mut cell, max_columns);
            cell_chars = 0;
            None
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            push_cell(&mut table, &mut row, &mut cell, max_columns);
            cell_chars = 0;
            pending = false;
            if table.rows.len() == max_rows {
                table.more_rows = true;
                return square(table);
            }
            table.rows.push(std::mem::take(&mut row));
            None
        } else {
            Some(c)
        };
        if let Some(c) = literal
            && cell_chars < MAX_CELL_CHARS
        {
            cell.push(c);
            cell_chars += 1;
        }
    }
    if pending {
        push_cell(&mut table, &mut row, &mut cell, max_columns);
        if table.rows.len() == max_rows {
            table.more_rows = true;
        } else {
            table.rows.push(row);
        }
    }
    square(table)
}

fn push_cell(table: &mut Table, row: &mut Vec<String>, cell: &mut String, max_columns: usize) {
    if row.len() < max_columns {
        row.push(std::mem::take(cell));
    } else {
        table.more_columns = true;
        cell.clear();
    }
}

/// Give every row as many cells as the widest.
fn square(mut table: Table) -> Table {
    let width = table.rows.iter().map(Vec::len).max().unwrap_or_default();
    for row in &mut table.rows {
        row.resize(width, String::new());
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str) -> Vec<Vec<String>> {
        parse(text, ',', 100, 100).rows
    }

    #[test]
    fn quotes_hold_delimiters_quotes_and_line_breaks() {
        assert_eq!(
            rows("a,b\r\n\"x, y\",\"say \"\"hi\"\"\"\n\"two\nlines\",\n"),
            [
                vec!["a", "b"],
                vec!["x, y", "say \"hi\""],
                vec!["two\nlines", ""],
            ]
        );
    }

    #[test]
    fn short_rows_are_padded_and_the_last_needs_no_newline() {
        assert_eq!(rows("a,b,c\n1"), [vec!["a", "b", "c"], vec!["1", "", ""]]);
        assert!(rows("").is_empty());
    }

    #[test]
    fn tabs_split_and_the_limits_are_reported() {
        let table = parse("a\tb\tc\n1\t2\t3\n4\t5\t6\n", '\t', 2, 2);
        assert_eq!(table.rows, [vec!["a", "b"], vec!["1", "2"]]);
        assert!(table.more_rows && table.more_columns);
        assert!(!parse("a\nb\n", ',', 2, 2).more_rows);
    }
}
