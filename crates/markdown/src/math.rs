//! Math, found in the source before pulldown-cmark folds it.
//!
//! `$…$`, `$$…$$`, `\(…\)` and `\[…\]` hold TeX, whose `_`, `*`, `\` and line breaks Markdown would
//! read as its own, so [`extract`] cuts each formula out and leaves a placeholder that no Markdown
//! rule touches; [`place`] puts the formulas in the finished tree. (`ENABLE_MATH` covers the dollar
//! forms only.) Fenced `math` blocks need none of this: the builder in [`crate::parse`] turns a
//! closed one into [`Block::Math`].
//!
//! An ordinary parse goes first, so what is code, a table cell or the end of a paragraph is what
//! CommonMark says it is. A formula never starts in or runs over code, never crosses a blank line or
//! a cell, and an opener with no closer stays text. Each opener looks at one closer, so the scan is
//! linear in the source however many are left open.

use std::fmt::Write as _;
use std::ops::Range;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

use crate::ast::{Block, Inline};

/// Around a formula's number in the parsed text. Noncharacters: Unicode reserves them for a
/// program's own use, and a source that has one is parsed without math.
const OPEN: char = '\u{FDD0}';
const CLOSE: char = '\u{FDD1}';

/// One formula cut out of a source.
pub(crate) struct Formula {
    /// The TeX between the delimiters.
    tex: String,
    /// The TeX with its delimiters, without the `>` of a quote around it.
    source: String,
    /// The exact source, for a place that shows it literally.
    raw: String,
    display: bool,
}

/// Whether `markdown` may hold math. Cheap, and never no when it does.
pub(crate) fn may_hold(markdown: &str) -> bool {
    markdown.contains('$')
        || markdown.contains("\\(")
        || markdown.contains("\\[")
        || markdown.contains("math") && (markdown.contains("```") || markdown.contains("~~~"))
}

/// `markdown` with every formula replaced by its placeholder, and the formulas. `None` when there
/// is none.
pub(crate) fn extract(markdown: &str, options: Options) -> Option<(String, Vec<Formula>)> {
    if markdown.contains([OPEN, CLOSE]) {
        return None;
    }
    if !["$", "\\(", "\\["]
        .iter()
        .any(|open| markdown.contains(open))
    {
        return None;
    }
    let layout = Layout::of(markdown, options);
    let tokens = tokens(markdown, &layout.code);
    let closers = closers(&tokens);
    let (mut out, mut formulas) = (String::new(), Vec::new());
    let (mut copied, mut at) = (0, 0);
    while at < tokens.len() {
        let found = closers[at].filter(|close| {
            layout.holds(&tokens[at], &tokens[*close])
                && reads_as_math(markdown, &tokens[at], &tokens[*close])
        });
        let Some(close) = found else {
            at += 1;
            continue;
        };
        let (from, to) = (tokens[at].start, tokens[close].end());
        out.push_str(&markdown[copied..from]);
        let _ = write!(out, "{OPEN}{}{CLOSE}", formulas.len());
        formulas.push(layout.formula(markdown, &tokens[at], &tokens[close]));
        copied = to;
        at = close + 1;
    }
    out.push_str(&markdown[copied..]);
    (!formulas.is_empty()).then_some((out, formulas))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Dollar,
    Dollars,
    /// Three or more: never a delimiter, but no formula runs over it.
    DollarRun,
    OpenParen,
    CloseParen,
    OpenBracket,
    CloseBracket,
}

struct Token {
    start: usize,
    len: usize,
    kind: Kind,
}

impl Token {
    fn end(&self) -> usize {
        self.start + self.len
    }
}

/// Every unescaped delimiter outside code, in order.
fn tokens(source: &str, code: &[Range<usize>]) -> Vec<Token> {
    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut code = code.iter().peekable();
    let mut i = 0;
    while i < bytes.len() {
        while code.next_if(|range| range.end <= i).is_some() {}
        if let Some(range) = code.peek().filter(|range| range.start <= i) {
            i = range.end;
            continue;
        }
        let (kind, len) = match bytes[i] {
            b'\\' => {
                let kind = match bytes.get(i + 1) {
                    Some(b'(') => Kind::OpenParen,
                    Some(b')') => Kind::CloseParen,
                    Some(b'[') => Kind::OpenBracket,
                    Some(b']') => Kind::CloseBracket,
                    _ => {
                        i += 2;
                        continue;
                    }
                };
                (kind, 2)
            }
            b'$' => {
                let len = bytes[i..].iter().take_while(|b| **b == b'$').count();
                let kind = match len {
                    1 => Kind::Dollar,
                    2 => Kind::Dollars,
                    _ => Kind::DollarRun,
                };
                (kind, len)
            }
            _ => {
                i += 1;
                continue;
            }
        };
        out.push(Token {
            start: i,
            len,
            kind,
        });
        i += len;
    }
    out
}

/// For each token, the one that would close it: the next of its closing kind. `$` takes only the
/// very next dollar, so no `$…$` holds another one.
fn closers(tokens: &[Token]) -> Vec<Option<usize>> {
    let mut out = vec![None; tokens.len()];
    let (mut dollar, mut dollars, mut paren, mut bracket) = (None, None, None, None);
    for (i, token) in tokens.iter().enumerate().rev() {
        match token.kind {
            Kind::Dollar => {
                out[i] = dollar.filter(|next: &usize| tokens[*next].kind == Kind::Dollar);
                dollar = Some(i);
            }
            Kind::Dollars => {
                out[i] = dollars;
                (dollar, dollars) = (Some(i), Some(i));
            }
            Kind::DollarRun => (dollar, dollars) = (Some(i), None),
            Kind::OpenParen => out[i] = paren,
            Kind::CloseParen => paren = Some(i),
            Kind::OpenBracket => out[i] = bracket,
            Kind::CloseBracket => bracket = Some(i),
        }
    }
    out
}

/// What an ordinary parse says about a source: where a formula may not start, end or cross.
#[derive(Default)]
struct Layout {
    /// Code spans and blocks, sorted.
    code: Vec<Range<usize>>,
    /// Raw HTML and `<…>` links: no delimiter in one counts.
    literal: Vec<Range<usize>>,
    /// Bare URLs: a `$` in one opens nothing.
    urls: Vec<Range<usize>>,
    tables: Vec<Range<usize>>,
    /// Where code, a table cell or a blank line starts: no formula crosses one.
    barriers: Vec<usize>,
    /// Where any block starts or ends: no inline formula crosses one.
    edges: Vec<usize>,
    /// From each position on, the end of the innermost list item or quote.
    containers: Vec<(usize, usize)>,
}

impl Layout {
    fn of(source: &str, options: Options) -> Self {
        let mut layout = Self::default();
        let mut open = Vec::new();
        for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
            match event {
                Event::Code(_) => layout.code.push(range),
                Event::Html(_) | Event::InlineHtml(_) => layout.literal.push(range),
                Event::Rule => layout.edges.push(range.start),
                Event::Start(tag) => match tag {
                    Tag::Link {
                        link_type: LinkType::Autolink | LinkType::Email,
                        ..
                    } => layout.literal.push(range),
                    Tag::Link { .. }
                    | Tag::Image { .. }
                    | Tag::Emphasis
                    | Tag::Strong
                    | Tag::Strikethrough
                    | Tag::Superscript
                    | Tag::Subscript => {}
                    tag => {
                        layout.edges.push(range.start);
                        match tag {
                            Tag::CodeBlock(_) => layout.code.push(range),
                            Tag::Table(_) => layout.tables.push(range),
                            Tag::TableCell => layout.barriers.extend([range.start, range.end]),
                            Tag::Item | Tag::BlockQuote(_) => {
                                open.push(range.end);
                                layout.containers.push((range.start, range.end));
                            }
                            _ => {}
                        }
                    }
                },
                Event::End(TagEnd::Item | TagEnd::BlockQuote(_)) => {
                    open.pop();
                    let outer = open.last().copied().unwrap_or(usize::MAX);
                    layout.containers.push((range.end, outer));
                }
                Event::End(TagEnd::Paragraph | TagEnd::Heading(_)) => {
                    layout.edges.push(range.end);
                }
                _ => {}
            }
        }
        layout.code.sort_by_key(|range| range.start);
        layout
            .barriers
            .extend(layout.code.iter().map(|range| range.start));
        let mut at = 0;
        for line in source.split_inclusive('\n') {
            if line
                .trim_matches(|c: char| c.is_whitespace() || c == '>')
                .is_empty()
            {
                layout.barriers.push(at);
            }
            at += line.len();
        }
        layout.barriers.sort_unstable();
        layout.edges.sort_unstable();
        layout.containers.sort_by_key(|(from, _)| *from);
        layout.urls = urls(source);
        layout
    }

    /// Whether a formula from `open` to `close` stays inside one stretch of text.
    fn holds(&self, open: &Token, close: &Token) -> bool {
        let (from, to) = (open.start, close.start);
        let crosses = |edges: &[usize]| {
            let next = edges.partition_point(|edge| *edge <= from);
            edges.get(next).is_some_and(|edge| *edge < close.end())
        };
        let container = self.containers.partition_point(|(start, _)| *start <= from);
        let end = container
            .checked_sub(1)
            .map_or(usize::MAX, |i| self.containers[i].1);
        to < end
            && !crosses(&self.barriers)
            && (is_display(open) || !crosses(&self.edges))
            && !inside(&self.literal, from)
            && !inside(&self.literal, to)
            && !inside(&self.urls, from)
    }

    fn formula(&self, source: &str, open: &Token, close: &Token) -> Formula {
        let raw = &source[open.start..close.end()];
        let mut cleaned = if raw.contains('\n') {
            unquoted(source, open.start, raw)
        } else {
            raw.to_owned()
        };
        if inside(&self.tables, open.start) {
            // How a cell writes a `|` of its own.
            cleaned = cleaned.replace("\\|", "|");
        }
        Formula {
            tex: cleaned[open.len..cleaned.len() - close.len]
                .trim()
                .to_owned(),
            source: cleaned,
            raw: raw.to_owned(),
            display: is_display(open),
        }
    }
}

fn is_display(open: &Token) -> bool {
    matches!(open.kind, Kind::Dollars | Kind::OpenBracket)
}

/// Whether `at` is in one of `ranges`, which are sorted and apart.
fn inside(ranges: &[Range<usize>], at: usize) -> bool {
    let next = ranges.partition_point(|range| range.start <= at);
    next > 0 && at < ranges[next - 1].end
}

/// The bare `http(s)://` URLs, each to the next whitespace.
fn urls(source: &str) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (at, _) in source.match_indices("://") {
        if out.last().is_some_and(|last| at < last.end) {
            continue;
        }
        let before = &source.as_bytes()[..at];
        let start = if before.ends_with(b"https") {
            at - 5
        } else if before.ends_with(b"http") {
            at - 4
        } else {
            continue;
        };
        let end = source[at..]
            .find(char::is_whitespace)
            .map_or(source.len(), |len| at + len);
        out.push(start..end);
    }
    out
}

/// `raw` (at `start` in `source`, over several lines) without the `>` that each line after the
/// first has when the formula is in a quote.
fn unquoted(source: &str, start: usize, raw: &str) -> String {
    let line = source[..start].rfind('\n').map_or(0, |at| at + 1);
    let depth = source[line..start]
        .chars()
        .take_while(|c| c.is_whitespace() || c.is_ascii_digit() || ">-*+.)".contains(*c))
        .filter(|c| *c == '>')
        .count();
    if depth == 0 {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    for (n, line) in raw.split_inclusive('\n').enumerate() {
        let mut rest = line;
        if n > 0 {
            for _ in 0..depth {
                let Some(inner) = rest.trim_start_matches([' ', '\t']).strip_prefix('>') else {
                    break;
                };
                rest = inner;
            }
        }
        out.push_str(rest);
    }
    out
}

/// Whether the text between two delimiters is a formula, not prose that happens to have them: two
/// prices, shell variables, escaped brackets.
fn reads_as_math(source: &str, open: &Token, close: &Token) -> bool {
    let tex = &source[open.end()..close.start];
    let (before, after) = (&source[..open.start], &source[close.end()..]);
    if tex.trim().is_empty() {
        return false;
    }
    match open.kind {
        Kind::Dollar => {
            !before.ends_with(|c: char| c.is_ascii_alphanumeric())
                && !tex.starts_with(char::is_whitespace)
                && !tex.ends_with(char::is_whitespace)
                && ends_a_formula(after)
                && !(tex.chars().nth(1).is_some()
                    && tex.ends_with(['-', '\u{2013}', '\u{2014}', '/', ':', '(']))
                && !is_prose(tex)
        }
        // `\[text\](url)`, a link someone escaped.
        Kind::OpenBracket => !after.starts_with('(') && !after.starts_with("\\("),
        Kind::OpenParen => !before.ends_with("\\]"),
        _ => true,
    }
}

/// Whether what follows a closing `$` lets it close: not a digit (`$5-$10`), a brace (`${A}/${B}`)
/// or a letter (`$HOME/$USER`), but the ending of `$n$th` is fine.
fn ends_a_formula(after: &str) -> bool {
    let word: &str = &after[..after.bytes().take_while(u8::is_ascii_alphanumeric).count()];
    !after.starts_with('{') && ["", "th", "st", "nd", "rd", "s"].contains(&word)
}

/// Words with a space around them and no sign of TeX: `$5 a month, or 10$`.
fn is_prose(tex: &str) -> bool {
    if tex.contains(['\\', '^', '_', '=', '{', '}']) || !tex.contains(char::is_whitespace) {
        return false;
    }
    let letters = if tex.starts_with(|c: char| c.is_ascii_digit()) {
        2
    } else {
        3
    };
    tex.split_whitespace().any(|word| {
        let word = word.trim_matches(|c: char| c.is_ascii_punctuation());
        word.len() >= letters && word.bytes().all(|b| b.is_ascii_alphabetic())
    })
}

/// Whether the fenced block written as `source` has its closing fence. While a reply streams the
/// last one has not, and shows as code until it does.
pub(crate) fn fence_is_closed(source: &str) -> bool {
    let bare = |line: &str| line.trim_matches([' ', '\t', '>', '\r', '\n']).to_owned();
    let mut lines = source.trim_end().lines();
    let (Some(first), Some(last)) = (lines.next(), lines.next_back()) else {
        return false;
    };
    let (first, last) = (bare(first), bare(last));
    let Some(marker) = first.chars().next() else {
        return false;
    };
    let run = first.chars().take_while(|c| *c == marker).count();
    last.chars().count() >= run && last.chars().all(|c| c == marker)
}

/// Puts `formulas` where their placeholders are. Display math in a paragraph becomes a block of its
/// own, between what is before and after it; where only inline content fits it stays inline. Code and
/// links get their source back.
pub(crate) fn place(blocks: Vec<Block>, formulas: &[Formula]) -> Vec<Block> {
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        out.push(match block {
            Block::Paragraph { content } => {
                place_paragraph(content, formulas, &mut out);
                continue;
            }
            Block::Heading { level, content } => Block::Heading {
                level,
                content: place_inlines(content, formulas),
            },
            Block::List {
                start,
                tight,
                mut items,
            } => {
                for item in &mut items {
                    item.blocks = place(std::mem::take(&mut item.blocks), formulas);
                }
                Block::List {
                    start,
                    tight,
                    items,
                }
            }
            Block::Quote { blocks } => Block::Quote {
                blocks: place(blocks, formulas),
            },
            Block::Code { language, text } => Block::Code {
                language: language.map(|language| literal(language, formulas)),
                text: literal(text, formulas),
            },
            Block::Table {
                alignments,
                mut header,
                mut rows,
            } => {
                for cell in std::iter::once(&mut header)
                    .chain(&mut rows)
                    .flat_map(|row| &mut row.cells)
                {
                    cell.content = place_inlines(std::mem::take(&mut cell.content), formulas);
                }
                Block::Table {
                    alignments,
                    header,
                    rows,
                }
            }
            Block::Collapsible { summary, children } => Block::Collapsible {
                summary: place_inlines(summary, formulas),
                children: place(children, formulas),
            },
            Block::Math { tex, source } => Block::Math {
                tex: literal(tex, formulas),
                source: literal(source, formulas),
            },
            Block::Rule => Block::Rule,
        });
    }
    out
}

fn place_paragraph(content: Vec<Inline>, formulas: &[Formula], out: &mut Vec<Block>) {
    let mut line = Vec::new();
    let flush = |line: &mut Vec<Inline>, out: &mut Vec<Block>| {
        trim(line);
        if !line.is_empty() {
            out.push(Block::Paragraph {
                content: std::mem::take(line),
            });
        }
    };
    let mut split = false;
    for inline in content {
        let Inline::Text { text } = inline else {
            line.push(place_inline(inline, formulas));
            continue;
        };
        for piece in pieces(&text, formulas) {
            match piece {
                Piece::Text(text) => line.push(Inline::Text {
                    text: text.to_owned(),
                }),
                Piece::Formula(formula) if formula.display => {
                    flush(&mut line, out);
                    split = true;
                    out.push(Block::Math {
                        tex: formula.tex.clone(),
                        source: formula.source.clone(),
                    });
                }
                Piece::Formula(formula) => line.push(inline_math(formula)),
            }
        }
    }
    if split {
        flush(&mut line, out);
    } else {
        out.push(Block::Paragraph { content: line });
    }
}

/// Drops the breaks and spaces at both ends of a line cut out of a paragraph.
fn trim(line: &mut Vec<Inline>) {
    let blank = |inline: &Inline| match inline {
        Inline::SoftBreak | Inline::HardBreak => true,
        Inline::Text { text } => text.trim().is_empty(),
        _ => false,
    };
    while line.last().is_some_and(blank) {
        line.pop();
    }
    let leading = line.iter().take_while(|inline| blank(inline)).count();
    line.drain(..leading);
    if let Some(Inline::Text { text }) = line.last_mut() {
        text.truncate(text.trim_end().len());
    }
    if let Some(Inline::Text { text }) = line.first_mut() {
        text.drain(..text.len() - text.trim_start().len());
    }
}

fn place_inlines(inlines: Vec<Inline>, formulas: &[Formula]) -> Vec<Inline> {
    let mut out = Vec::with_capacity(inlines.len());
    for inline in inlines {
        match inline {
            Inline::Text { text } => {
                out.extend(
                    pieces(&text, formulas)
                        .into_iter()
                        .map(|piece| match piece {
                            Piece::Text(text) => Inline::Text {
                                text: text.to_owned(),
                            },
                            Piece::Formula(formula) => inline_math(formula),
                        }),
                )
            }
            inline => out.push(place_inline(inline, formulas)),
        }
    }
    out
}

fn place_inline(inline: Inline, formulas: &[Formula]) -> Inline {
    match inline {
        Inline::Emphasis { content } => Inline::Emphasis {
            content: place_inlines(content, formulas),
        },
        Inline::Strong { content } => Inline::Strong {
            content: place_inlines(content, formulas),
        },
        Inline::Strikethrough { content } => Inline::Strikethrough {
            content: place_inlines(content, formulas),
        },
        Inline::Code { text } => Inline::Code {
            text: literal(text, formulas),
        },
        Inline::Link {
            url,
            title,
            content,
        } => Inline::Link {
            url: literal(url, formulas),
            title: title.map(|title| literal(title, formulas)),
            content: place_inlines(content, formulas),
        },
        inline @ (Inline::Text { .. }
        | Inline::Reference { .. }
        | Inline::Math { .. }
        | Inline::SoftBreak
        | Inline::HardBreak) => inline,
    }
}

fn inline_math(formula: &Formula) -> Inline {
    Inline::Math {
        tex: formula.tex.clone(),
        source: formula.source.clone(),
    }
}

enum Piece<'a> {
    Text(&'a str),
    Formula(&'a Formula),
}

/// `text` cut at its placeholders, with no empty text.
fn pieces<'a>(text: &'a str, formulas: &'a [Formula]) -> Vec<Piece<'a>> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(OPEN) {
        if !before.is_empty() {
            out.push(Piece::Text(before));
        }
        rest = after;
        if let Some((number, after)) = after.split_once(CLOSE)
            && let Some(formula) = number.parse::<usize>().ok().and_then(|n| formulas.get(n))
        {
            out.push(Piece::Formula(formula));
            rest = after;
        }
    }
    if !rest.is_empty() {
        out.push(Piece::Text(rest));
    }
    out
}

/// `text` with each placeholder as the formula was written.
fn literal(text: String, formulas: &[Formula]) -> String {
    if !text.contains(OPEN) {
        return text;
    }
    pieces(&text, formulas)
        .into_iter()
        .map(|piece| match piece {
            Piece::Text(text) => text,
            Piece::Formula(formula) => &formula.raw,
        })
        .collect()
}
