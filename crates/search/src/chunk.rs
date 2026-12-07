//! Cutting long text into the pieces that are embedded.
//!
//! v1 embeds a plan, task or note as one vector over its first 8191 characters, so a long
//! description is cut off. Here long text is split into overlapping windows instead, each its own
//! vector, so the end of a long description is searchable and a hit can show the part that matched.
//! Text that fits one window is one chunk, which is what v1 does for nearly every entity.

/// The most characters in a chunk: about 500 tokens, where a CPU embedding costs 100 to 200 ms.
pub const CHUNK_CHARS: usize = 2_000;

/// How many characters a chunk repeats from the end of the one before, so a sentence cut by a
/// boundary is whole in one of them.
pub const CHUNK_OVERLAP: usize = 200;

/// A chunk ends at the last paragraph, line, sentence or word break in its final quarter, rather
/// than mid-word.
const BREAK_WINDOW: usize = CHUNK_CHARS / 4;

/// A hard boundary in an entity's text: no chunk spans it, so the text on either side is chunked on
/// its own. A chat's body puts one between groups of turns (`ot-store`), so a new turn changes only
/// the last group's chunks and the rest keep their embeddings (plan f7745a8b).
pub const SECTION_BREAK: char = '\u{0C}';

/// Split `text` into chunks of at most [`CHUNK_CHARS`] characters, overlapping by about
/// [`CHUNK_OVERLAP`], never across a [`SECTION_BREAK`]. Blank text gives none.
#[must_use]
pub fn chunk(text: &str) -> Vec<String> {
    text.split(SECTION_BREAK).flat_map(chunk_section).collect()
}

fn chunk_section(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.trim().chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let mut end = (start + CHUNK_CHARS).min(chars.len());
        if end < chars.len() {
            end = break_point(&chars, start, end);
        }
        let piece: String = chars[start..end].iter().collect();
        let piece = piece.trim();
        if !piece.is_empty() {
            chunks.push(piece.to_owned());
        }
        if end >= chars.len() {
            break;
        }
        // Back up for the overlap, to the start of a word, but always move forward.
        let mut next = end.saturating_sub(CHUNK_OVERLAP).max(start + 1);
        while next < end && !chars[next - 1].is_whitespace() {
            next += 1;
        }
        start = next;
    }
    chunks
}

/// The best place to end a chunk that would otherwise end at `end`: after the last paragraph
/// break, else line break, else sentence end, else space within the final [`BREAK_WINDOW`].
fn break_point(chars: &[char], start: usize, end: usize) -> usize {
    let floor = end.saturating_sub(BREAK_WINDOW).max(start + 1);
    let rfind = |wanted: &dyn Fn(usize) -> bool| (floor..end).rev().find(|&i| wanted(i));
    let paragraph = |i: usize| chars[i] == '\n' && i > 0 && chars[i - 1] == '\n';
    let line = |i: usize| chars[i] == '\n';
    let sentence = |i: usize| {
        chars[i].is_whitespace() && i > 0 && matches!(chars[i - 1], '.' | '!' | '?' | ':' | ';')
    };
    let space = |i: usize| chars[i].is_whitespace();
    [
        &paragraph as &dyn Fn(usize) -> bool,
        &line,
        &sentence,
        &space,
    ]
    .into_iter()
    .find_map(rfind)
    .map_or(end, |i| i + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_chunk_spans_a_section_break() {
        let text = format!("first part{SECTION_BREAK}second part{SECTION_BREAK} {SECTION_BREAK}");
        assert_eq!(chunk(&text), vec!["first part", "second part"]);
    }

    #[test]
    fn blank_text_has_no_chunks_and_short_text_is_one() {
        assert!(chunk("  \n ").is_empty());
        assert_eq!(chunk("  one small note \n"), ["one small note"]);
        let exact = "x".repeat(CHUNK_CHARS);
        assert_eq!(chunk(&exact), [exact]);
    }

    fn long_text() -> String {
        (0..900)
            .map(|n| format!("word{n}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn long_text_is_windows_that_overlap_and_cover_everything() {
        let text = long_text();
        let chunks = chunk(&text);
        assert!(chunks.len() > 2, "{} chunks", chunks.len());
        for piece in &chunks {
            assert!(piece.chars().count() <= CHUNK_CHARS);
            assert_eq!(piece, piece.trim());
        }
        for word in text.split(' ') {
            assert!(
                chunks
                    .iter()
                    .any(|piece| piece.split(' ').any(|w| w == word)),
                "{word} is in no chunk: words are never cut"
            );
        }
        // Neighbours share their seam.
        for pair in chunks.windows(2) {
            let last = pair[0].rsplit(' ').next().unwrap_or_default();
            assert!(
                pair[1].split(' ').any(|w| w == last),
                "{last} should open the overlap"
            );
        }
    }

    #[test]
    fn breaks_prefer_paragraphs() {
        let paragraph = "a".repeat(1_700);
        let text = format!("{paragraph}\n\n{}", "b".repeat(1_000));
        let chunks = chunk(&text);
        assert_eq!(chunks[0], paragraph);
    }

    #[test]
    fn unbroken_and_multibyte_text_terminates() {
        let solid = "é".repeat(CHUNK_CHARS * 3);
        let chunks = chunk(&solid);
        assert!(chunks.len() >= 3);
        assert!(chunks.iter().all(|c| c.chars().count() <= CHUNK_CHARS));
    }
}
