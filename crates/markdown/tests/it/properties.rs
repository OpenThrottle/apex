//! Fuzz-style properties: any input parses without panicking, and the tree keeps its invariants.
//! Inputs come from a fixed-seed generator over Markdown's punctuation, so failures reproduce.

use ot_markdown::{
    Block, Document, Inline, MAX_BLOCK_DEPTH, MAX_INLINE_DEPTH, highlight, parse, to_plain_text,
};

/// Fragments that exercise every construct and its edge cases, including broken ones.
const PIECES: &[&str] = &[
    "#",
    "# ",
    "####### ",
    "*",
    "**",
    "_",
    "~~",
    "`",
    "```",
    "```rust\n",
    "    ",
    "> ",
    ">> ",
    "- ",
    "* ",
    "1. ",
    "3) ",
    "- [ ] ",
    "- [x] ",
    "[",
    "]",
    "(",
    ")",
    "![",
    "](",
    "<",
    ">",
    "</b>",
    "<div>",
    "|",
    "| --- |",
    ":-:",
    "---",
    "***",
    "\n",
    "\n\n",
    "  \n",
    "\\",
    "&amp;",
    "&#0;",
    "https://",
    "http://a.b/(c)",
    "www.x.y",
    "mailto:a@b",
    "javascript:",
    "[^1]",
    "[^1]: ",
    "$",
    "\t",
    "é",
    "→",
    "👍🏽",
    "\u{0}",
    "\r\n",
    "word",
    " ",
    "a.",
    "x_y",
    "<https://a.b>",
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn input(rng: &mut Rng) -> String {
    let len = rng.below(60);
    (0..len).map(|_| PIECES[rng.below(PIECES.len())]).collect()
}

fn check_inlines(inlines: &[Inline], in_link: bool) {
    for inline in inlines {
        match inline {
            Inline::Link { content, .. } => {
                assert!(!in_link, "a link inside a link");
                assert!(!content.is_empty(), "a link with no text");
                check_inlines(content, true);
            }
            Inline::Emphasis { content }
            | Inline::Strong { content }
            | Inline::Strikethrough { content } => {
                assert!(!content.is_empty(), "an empty span");
                check_inlines(content, in_link);
            }
            Inline::Text { .. }
            | Inline::Code { .. }
            | Inline::Reference { .. }
            | Inline::Math { .. }
            | Inline::SoftBreak
            | Inline::HardBreak => {}
        }
    }
    for pair in inlines.windows(2) {
        let both_text = matches!(pair, [Inline::Text { .. }, Inline::Text { .. }]);
        assert!(!both_text, "adjacent text runs were not merged");
    }
}

fn check_blocks(blocks: &[Block]) {
    for block in blocks {
        match block {
            Block::Heading { level, content } => {
                assert!((1..=6).contains(level), "heading level {level}");
                check_inlines(content, false);
            }
            Block::Paragraph { content } => {
                assert!(!content.is_empty(), "an empty paragraph");
                check_inlines(content, false);
            }
            Block::List { items, .. } => items.iter().for_each(|i| check_blocks(&i.blocks)),
            Block::Quote { blocks } => check_blocks(blocks),
            Block::Table { header, rows, .. } => std::iter::once(header)
                .chain(rows)
                .flat_map(|r| &r.cells)
                .for_each(|c| check_inlines(&c.content, false)),
            Block::Collapsible { summary, children } => {
                check_inlines(summary, false);
                check_blocks(children);
            }
            Block::Code { .. } | Block::Math { .. } | Block::Rule => {}
        }
    }
}

#[test]
fn any_input_parses_and_keeps_the_invariants() {
    let mut rng = Rng(0x0123_4567_89AB_CDEF);
    for _ in 0..10_000 {
        let source = input(&mut rng);
        let doc = parse(&source);
        check_blocks(&doc.blocks);
        let _ = to_plain_text(&doc);
        let json = serde_json::to_string(&doc).unwrap();
        let back: Document = serde_json::from_str(&json).unwrap();
        assert_eq!(back, doc, "round trip failed for {source:?}");
    }
}

#[test]
fn any_input_highlights_into_contiguous_runs() {
    let mut rng = Rng(0x0FED_CBA9_8765_4321);
    for _ in 0..10_000 {
        let source = input(&mut rng);
        let runs = highlight(&source);
        let mut at = 0;
        for (n, run) in runs.iter().enumerate() {
            assert_eq!(run.range.start, at, "a gap or overlap in {source:?}");
            assert!(
                run.range.start < run.range.end,
                "an empty run in {source:?}"
            );
            assert!(
                source.get(run.range.clone()).is_some(),
                "a run off a char boundary"
            );
            if n > 0 {
                assert_ne!(runs[n - 1].style, run.style, "unmerged runs in {source:?}");
            }
            at = run.range.end;
        }
        assert_eq!(at, source.len(), "runs stop short in {source:?}");
    }
}

fn block_depth(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            Block::Quote { blocks } => 1 + block_depth(blocks),
            Block::Collapsible { children, .. } => 1 + block_depth(children),
            Block::List { items, .. } => {
                1 + items
                    .iter()
                    .map(|i| block_depth(&i.blocks))
                    .max()
                    .unwrap_or(0)
            }
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

fn inline_depth(inlines: &[Inline]) -> usize {
    inlines
        .iter()
        .map(|i| match i {
            Inline::Emphasis { content }
            | Inline::Strong { content }
            | Inline::Strikethrough { content }
            | Inline::Link { content, .. } => 1 + inline_depth(content),
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

fn max_inline_depth(blocks: &[Block]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            Block::Heading { content, .. } | Block::Paragraph { content } => inline_depth(content),
            Block::Quote { blocks } => max_inline_depth(blocks),
            Block::Collapsible { summary, children } => {
                inline_depth(summary).max(max_inline_depth(children))
            }
            Block::List { items, .. } => items
                .iter()
                .map(|i| max_inline_depth(&i.blocks))
                .max()
                .unwrap_or(0),
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

#[test]
fn deep_nesting_is_capped_and_keeps_its_text() {
    for piece in ["> ", "- ", "1. ", "* > ", "*", "[", "  - ", "> - [ ] "] {
        let source = piece.repeat(1_000) + "end";
        let doc = parse(&source);
        assert!(
            block_depth(&doc.blocks) <= MAX_BLOCK_DEPTH,
            "{piece:?} nests too deep"
        );
        assert!(
            to_plain_text(&doc).contains("end"),
            "{piece:?} lost its text"
        );
        let json = serde_json::to_string(&doc).unwrap();
        let back: Document = serde_json::from_str(&json).unwrap();
        assert_eq!(back, doc);
    }
    let spans: String = (0..500)
        .map(|i| ["*a ", "**b ", "~~c ", "[d "][i % 4])
        .collect::<String>()
        + "x"
        + &(0..500)
            .rev()
            .map(|i| ["*", "**", "~~", "](https://e.f)"][i % 4])
            .collect::<String>();
    let doc = parse(&spans);
    let depth = max_inline_depth(&doc.blocks);
    assert!(depth <= MAX_INLINE_DEPTH, "inline depth {depth}");
    let json = serde_json::to_string(&doc).unwrap();
    let back: Document = serde_json::from_str(&json).unwrap();
    assert_eq!(back, doc);
}

#[test]
fn empty_and_blank_inputs_are_empty_documents() {
    assert!(parse("").is_empty());
    assert!(parse("  \n\n\t\n").is_empty());
}
