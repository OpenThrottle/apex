//! Source highlighting for an editor: which bytes of the Markdown *as typed* are a heading, bold,
//! code, a link, or the syntax that makes them so. The composer draws its draft with these runs
//! while it is being typed, so the syntax stays visible (dimmed) and the text takes its style.
//!
//! [`parse`](crate::parse) builds a tree for rendering and throws positions away; this walks the
//! same pulldown-cmark events with their source ranges instead, and folds the overlapping ranges
//! into flat, contiguous runs that cover the whole input.

use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag};

/// How one run of the source draws. Several can hold at once (a bold word in a heading).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SourceStyle {
    /// 1 to 6 inside a heading, 0 elsewhere.
    pub heading: u8,
    pub strong: bool,
    pub emphasis: bool,
    pub strikethrough: bool,
    /// An inline code span.
    pub code: bool,
    /// A fenced or indented code block, fences included.
    pub code_block: bool,
    pub link: bool,
    pub quote: bool,
    /// A list item's bullet, number or task box.
    pub list_marker: bool,
    /// Markdown punctuation that styles something else: `#`, `**`, `` ` ``, `>`, `](url)`, `---`.
    pub syntax: bool,
}

impl SourceStyle {
    /// True when the run draws as plain text.
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }
}

/// A contiguous stretch of the source with one style. `range` is in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRun {
    pub range: Range<usize>,
    pub style: SourceStyle,
}

#[derive(Clone, Copy)]
enum Mark {
    Heading(u8),
    Strong,
    Emphasis,
    Strikethrough,
    Code,
    CodeBlock,
    Link,
    Quote,
    ListMarker,
    Syntax,
}

impl Mark {
    fn apply(self, style: &mut SourceStyle) {
        match self {
            Self::Heading(level) => style.heading = level,
            Self::Strong => style.strong = true,
            Self::Emphasis => style.emphasis = true,
            Self::Strikethrough => style.strikethrough = true,
            Self::Code => style.code = true,
            Self::CodeBlock => style.code_block = true,
            Self::Link => style.link = true,
            Self::Quote => style.quote = true,
            Self::ListMarker => style.list_marker = true,
            Self::Syntax => style.syntax = true,
        }
    }
}

/// Runs covering all of `markdown`, in order, adjacent runs never sharing a style. Every range
/// starts and ends on a char boundary. Never fails: text the parser does not style is one plain
/// run.
pub fn highlight(markdown: &str) -> Vec<SourceRun> {
    if markdown.is_empty() {
        return Vec::new();
    }
    let marks = collect_marks(markdown);
    flatten(markdown, &marks)
}

fn collect_marks(src: &str) -> Vec<(Range<usize>, Mark)> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH;
    let mut marks = Vec::new();
    let mut push = |range: Range<usize>, mark: Mark| {
        if range.start < range.end && range.end <= src.len() {
            marks.push((range, mark));
        }
    };
    for (event, range) in Parser::new_ext(src, options).into_offset_iter() {
        let text = src.get(range.clone()).unwrap_or_default();
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                push(range.clone(), Mark::Heading(level as u8));
                let hashes = leading(text, |c| c == ' ' || c == '\t', 3);
                let marker = hashes + leading(&text[hashes..], |c| c == '#', 6);
                if marker > hashes {
                    let space = leading(&text[marker..], |c| c == ' ' || c == '\t', usize::MAX);
                    push(range.start..range.start + marker + space, Mark::Syntax);
                }
            }
            Event::Start(Tag::Strong) => {
                push(range.clone(), Mark::Strong);
                delimiters(&mut push, &range, 2);
            }
            Event::Start(Tag::Emphasis) => {
                push(range.clone(), Mark::Emphasis);
                delimiters(&mut push, &range, 1);
            }
            Event::Start(Tag::Strikethrough) => {
                push(range.clone(), Mark::Strikethrough);
                delimiters(&mut push, &range, leading(text, |c| c == '~', 2));
            }
            Event::Code(_) => {
                push(range.clone(), Mark::Code);
                delimiters(&mut push, &range, leading(text, |c| c == '`', usize::MAX));
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                push(range.clone(), Mark::CodeBlock);
                if matches!(kind, CodeBlockKind::Fenced(_)) {
                    fence_lines(&mut push, text, range.start);
                }
            }
            Event::Start(Tag::Link { .. } | Tag::Image { .. }) => {
                push(range.clone(), Mark::Link);
                link_syntax(&mut push, text, range.start);
            }
            Event::Start(Tag::BlockQuote(_)) => {
                push(range.clone(), Mark::Quote);
                quote_markers(&mut push, text, range.start);
            }
            Event::Start(Tag::Item) => {
                let indent = leading(text, |c| c == ' ' || c == '\t', usize::MAX);
                let marker = list_marker_len(&text[indent..]);
                if marker > 0 {
                    push(
                        range.start + indent..range.start + indent + marker,
                        Mark::ListMarker,
                    );
                }
            }
            Event::TaskListMarker(_) => push(range, Mark::ListMarker),
            Event::Rule => push(range, Mark::Syntax),
            _ => {}
        }
    }
    marks
}

/// How many leading chars of `text` (at most `max`) satisfy `pred`, in bytes. Every predicate
/// here matches ASCII only, so chars and bytes agree.
fn leading(text: &str, pred: impl Fn(char) -> bool, max: usize) -> usize {
    text.chars().take(max).take_while(|&c| pred(c)).count()
}

/// Marks `width` bytes at each end of `range` as syntax, when the range is long enough to hold
/// both.
fn delimiters(push: &mut impl FnMut(Range<usize>, Mark), range: &Range<usize>, width: usize) {
    if width == 0 || range.end - range.start < width * 2 {
        return;
    }
    push(range.start..range.start + width, Mark::Syntax);
    push(range.end - width..range.end, Mark::Syntax);
}

/// The opening fence line, and the closing one when the block has it.
fn fence_lines(push: &mut impl FnMut(Range<usize>, Mark), text: &str, base: usize) {
    let first = text.find('\n').unwrap_or(text.len());
    push(base..base + first, Mark::Syntax);
    let body = text.trim_end_matches('\n');
    if let Some(last_start) = body.rfind('\n').map(|i| i + 1)
        && last_start > first
        && is_fence(&body[last_start..])
    {
        push(base + last_start..base + body.len(), Mark::Syntax);
    }
}

/// A line that is only a code fence: up to three spaces, then three or more backticks or tildes.
pub fn is_fence(line: &str) -> bool {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return false;
    }
    let trimmed = trimmed.trim_end();
    let Some(first) = trimmed.chars().next() else {
        return false;
    };
    (first == '`' || first == '~') && trimmed.len() >= 3 && trimmed.chars().all(|c| c == first)
}

/// `[` and everything from `](` on, in an inline link. An autolink (`<…>`) has neither.
fn link_syntax(push: &mut impl FnMut(Range<usize>, Mark), text: &str, base: usize) {
    if !text.starts_with('[') {
        return;
    }
    push(base..base + 1, Mark::Syntax);
    if let Some(close) = text.rfind("](") {
        push(base + close..base + text.len(), Mark::Syntax);
    } else if text.ends_with(']') {
        push(base + text.len() - 1..base + text.len(), Mark::Syntax);
    }
}

/// The `>` (and the space after it) that starts each line of a quote.
fn quote_markers(push: &mut impl FnMut(Range<usize>, Mark), text: &str, base: usize) {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let indent = leading(line, |c| c == ' ', 3);
        if line[indent..].starts_with('>') {
            let space = usize::from(line[indent + 1..].starts_with(' '));
            push(
                base + offset + indent..base + offset + indent + 1 + space,
                Mark::Syntax,
            );
        }
        offset += line.len();
    }
}

/// The length of a list marker at the start of `text` with the spaces after it: `- `, `* `,
/// `+ `, `1. `, `12) `. Zero when `text` does not start with one.
pub fn list_marker_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    let marker = match bytes.first() {
        Some(b'-' | b'*' | b'+') => 1,
        Some(b'0'..=b'9') => {
            let digits = bytes
                .iter()
                .take(9)
                .take_while(|b| b.is_ascii_digit())
                .count();
            match bytes.get(digits) {
                Some(b'.' | b')') => digits + 1,
                _ => return 0,
            }
        }
        _ => return 0,
    };
    let spaces = bytes[marker..]
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    match bytes.get(marker) {
        None | Some(b'\n' | b'\r') => marker,
        Some(_) if spaces > 0 => marker + spaces,
        Some(_) => 0,
    }
}

/// Folds overlapping marks into contiguous runs. Boundaries are the marks' ends (all on char
/// boundaries, since pulldown-cmark ranges are and every delimiter is ASCII); each segment between
/// two takes every mark covering it.
fn flatten(src: &str, marks: &[(Range<usize>, Mark)]) -> Vec<SourceRun> {
    let mut cuts: Vec<usize> = marks
        .iter()
        .flat_map(|(range, _)| [range.start, range.end])
        .chain([0, src.len()])
        .filter(|&cut| src.is_char_boundary(cut))
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut runs: Vec<SourceRun> = Vec::new();
    for pair in cuts.windows(2) {
        let [start, end] = [pair[0], pair[1]];
        let mut style = SourceStyle::default();
        marks
            .iter()
            .filter(|(range, _)| range.start <= start && end <= range.end)
            .for_each(|(_, mark)| mark.apply(&mut style));
        match runs.last_mut() {
            Some(last) if last.style == style => last.range.end = end,
            _ => runs.push(SourceRun {
                range: start..end,
                style,
            }),
        }
    }
    runs
}

/// What a run of source code is, for its colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CodeClass {
    #[default]
    Plain,
    Comment,
    Text,
    Number,
    Keyword,
}

/// A contiguous stretch of code of one class. `range` is in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeRun {
    pub range: Range<usize>,
    pub class: CodeClass,
}

/// How one family of languages writes comments and strings.
struct Syntax {
    line: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    quotes: &'static [char],
    keywords: &'static str,
}

fn syntax_of(extension: &str) -> Option<Syntax> {
    let syntax = |line, block, quotes, keywords| {
        Some(Syntax {
            line,
            block,
            quotes,
            keywords,
        })
    };
    let slashes: &[&str] = &["//"];
    let hash: &[&str] = &["#"];
    let block = Some(("/*", "*/"));
    match extension {
        // Rust: `'` is mostly a lifetime, so only `"` opens a string.
        "rs" => syntax(
            slashes,
            block,
            &['"'],
            "as async await break const continue crate dyn else enum extern false fn for if impl in \
             let loop match mod move mut pub ref return self Self static struct super trait true \
             type unsafe use where while",
        ),
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" => syntax(
            slashes,
            block,
            &['"', '\'', '`'],
            "async await break case catch class const continue default delete do else enum export \
             extends false finally for from function if import in instanceof interface let new \
             null return super switch this throw true try type typeof undefined var void while yield",
        ),
        "c" | "h" | "cpp" | "hpp" | "cc" | "java" | "kt" | "swift" | "go" | "cs" => syntax(
            slashes,
            block,
            &['"', '\'', '`'],
            "auto bool break case catch char class const continue default defer do double else enum \
             extends false final float for func fun go if import int interface let long new nil \
             null package private protected public return short static struct switch this throw \
             true try type val var void while",
        ),
        "py" | "rb" => syntax(
            hash,
            None,
            &['"', '\''],
            "and as assert async await begin break class continue def del do elif else elsif end \
             except False finally for from global if import in is lambda module nil None nonlocal \
             not or pass raise require rescue return self True try unless until when while with yield",
        ),
        "sh" | "bash" | "zsh" | "yml" | "yaml" | "toml" => syntax(
            hash,
            None,
            &['"', '\''],
            "case do done elif else esac export false fi for function if in local null return then \
             true until while",
        ),
        "json" => syntax(&[], None, &['"'], "false null true"),
        "sql" => syntax(
            &["--"],
            block,
            &['\''],
            "ADD ALTER AND AS BY CREATE DELETE DROP FROM GROUP INDEX INSERT INTO JOIN LEFT LIMIT \
             NOT NULL ON OR ORDER PRIMARY SELECT SET TABLE UPDATE VALUES WHERE add alter and as by \
             create delete drop from group index insert into join left limit not null on or order \
             primary select set table update values where",
        ),
        "css" | "scss" => syntax(&[], block, &['"', '\''], ""),
        _ => None,
    }
}

/// Runs covering all of `code`, a source file with this lower-case `extension`: comments, strings,
/// numbers and keywords. An unknown language is one plain run. A scan, not a parse: good enough to
/// read by, and it never fails.
pub fn highlight_code(extension: &str, code: &str) -> Vec<CodeRun> {
    fn push(runs: &mut Vec<CodeRun>, range: Range<usize>, class: CodeClass) {
        match runs.last_mut() {
            Some(last) if last.class == class => last.range.end = range.end,
            _ => runs.push(CodeRun { range, class }),
        }
    }
    let mut runs = Vec::new();
    let Some(syntax) = syntax_of(extension) else {
        if !code.is_empty() {
            push(&mut runs, 0..code.len(), CodeClass::Plain);
        }
        return runs;
    };
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut at = 0;
    while at < code.len() {
        let rest = &code[at..];
        let Some(first) = rest.chars().next() else {
            break;
        };
        let (len, class) = if syntax.line.iter().any(|mark| rest.starts_with(mark)) {
            (rest.find('\n').unwrap_or(rest.len()), CodeClass::Comment)
        } else if let Some((open, close)) = syntax.block
            && let Some(inside) = rest.strip_prefix(open)
        {
            let len = inside
                .find(close)
                .map_or(rest.len(), |end| open.len() + end + close.len());
            (len, CodeClass::Comment)
        } else if syntax.quotes.contains(&first) {
            (string_len(rest, first), CodeClass::Text)
        } else if word(first) {
            let len = rest.find(|c| !word(c)).unwrap_or(rest.len());
            let token = &rest[..len];
            let class = if first.is_ascii_digit() {
                CodeClass::Number
            } else if syntax.keywords.split_whitespace().any(|k| k == token) {
                CodeClass::Keyword
            } else {
                CodeClass::Plain
            };
            (len, class)
        } else {
            (first.len_utf8(), CodeClass::Plain)
        };
        push(&mut runs, at..at + len, class);
        at += len;
    }
    runs
}

/// The bytes of the string `quote` opens at the start of `rest`: to its closing quote, past any
/// escaped one, or to the end of the line when it never closes (a backtick string runs on).
fn string_len(rest: &str, quote: char) -> usize {
    let mut escaped = false;
    for (index, c) in rest.char_indices().skip(1) {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == quote {
            return index + c.len_utf8();
        } else if c == '\n' && quote != '`' {
            return index;
        }
    }
    rest.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(text, style)` for every run that is not plain.
    fn styled(src: &str) -> Vec<(&str, SourceStyle)> {
        highlight(src)
            .into_iter()
            .filter(|run| !run.style.is_plain())
            .map(|run| (&src[run.range], run.style))
            .collect()
    }

    fn syntax(src: &str) -> Vec<&str> {
        highlight(src)
            .into_iter()
            .filter(|run| run.style.syntax)
            .map(|run| &src[run.range])
            .collect()
    }

    #[test]
    fn code_is_coloured_by_comment_string_number_and_keyword() {
        let src = "fn a<'x>() { let s = \"q\\\"uote\"; 42 } // é\n/* open";
        let runs = highlight_code("rs", src);
        assert_eq!(runs.first().map(|r| r.range.start), Some(0));
        assert_eq!(runs.last().map(|r| r.range.end), Some(src.len()));
        let coloured: Vec<(&str, CodeClass)> = runs
            .iter()
            .filter(|run| run.class != CodeClass::Plain)
            .map(|run| (&src[run.range.clone()], run.class))
            .collect();
        assert_eq!(
            coloured,
            [
                ("fn", CodeClass::Keyword),
                ("let", CodeClass::Keyword),
                ("\"q\\\"uote\"", CodeClass::Text),
                ("42", CodeClass::Number),
                ("// é", CodeClass::Comment),
                ("/* open", CodeClass::Comment),
            ]
        );
        assert_eq!(highlight_code("nope", "a b").len(), 1);
        assert!(highlight_code("rs", "").is_empty());
    }

    #[test]
    fn runs_cover_the_input_in_order() {
        let src = "# Title\n\nSome **bold** and `code` with é.\n";
        let runs = highlight(src);
        assert_eq!(runs.first().map(|r| r.range.start), Some(0));
        assert_eq!(runs.last().map(|r| r.range.end), Some(src.len()));
        for pair in runs.windows(2) {
            assert_eq!(pair[0].range.end, pair[1].range.start);
            assert_ne!(pair[0].style, pair[1].style);
        }
        assert!(highlight("").is_empty());
    }

    #[test]
    fn headings_dim_their_hashes() {
        let src = "## Plan\n";
        assert_eq!(syntax(src), vec!["## "]);
        assert!(styled(src).iter().all(|(_, style)| style.heading == 2));
    }

    #[test]
    fn emphasis_strong_strike_and_code_dim_their_delimiters() {
        assert_eq!(syntax("a *b* c"), vec!["*", "*"]);
        assert_eq!(syntax("a **b** c"), vec!["**", "**"]);
        assert_eq!(syntax("a ~~b~~ c"), vec!["~~", "~~"]);
        assert_eq!(syntax("a ``b`` c"), vec!["``", "``"]);
        let bold = styled("**b**");
        assert!(bold.iter().all(|(_, style)| style.strong));
        assert!(bold.contains(&(
            "b",
            SourceStyle {
                strong: true,
                ..SourceStyle::default()
            }
        )));
        let code = styled("x `y` z");
        assert!(code.contains(&(
            "y",
            SourceStyle {
                code: true,
                ..SourceStyle::default()
            }
        )));
    }

    #[test]
    fn nested_styles_combine() {
        let runs = styled("# a **b**");
        let b = runs.iter().find(|(text, _)| *text == "b").map(|(_, s)| *s);
        assert_eq!(
            b,
            Some(SourceStyle {
                heading: 1,
                strong: true,
                ..SourceStyle::default()
            })
        );
    }

    #[test]
    fn links_dim_brackets_and_url() {
        let src = "see [docs](https://example.com) now";
        assert_eq!(syntax(src), vec!["[", "](https://example.com)"]);
        let docs = styled(src).into_iter().find(|(text, _)| *text == "docs");
        assert_eq!(docs.map(|(_, s)| s.link), Some(true));
    }

    #[test]
    fn quotes_lists_and_rules() {
        let quote = "> one\n> two\n";
        assert_eq!(syntax(quote), vec!["> ", "> "]);
        assert!(styled(quote).iter().all(|(_, style)| style.quote));

        let list = "- one\n- [x] two\n10. three\n";
        let markers: Vec<&str> = highlight(list)
            .into_iter()
            .filter(|run| run.style.list_marker)
            .map(|run| &list[run.range])
            .collect();
        assert_eq!(markers, vec!["- ", "- [x]", "10. "]);
        assert_eq!(syntax("a\n\n---\n"), vec!["---\n"]);
    }

    #[test]
    fn an_open_fence_styles_everything_after_it() {
        let src = "text\n```rust\nlet a = 1;\n";
        let code: Vec<&str> = highlight(src)
            .into_iter()
            .filter(|run| run.style.code_block)
            .map(|run| &src[run.range])
            .collect();
        assert_eq!(code.concat(), "```rust\nlet a = 1;\n");
        assert_eq!(syntax(src), vec!["```rust"]);

        let closed = "```\nx\n```\n";
        assert_eq!(syntax(closed), vec!["```", "```"]);
    }

    #[test]
    fn list_marker_lengths() {
        assert_eq!(list_marker_len("- a"), 2);
        assert_eq!(list_marker_len("*   a"), 4);
        assert_eq!(list_marker_len("12) a"), 4);
        assert_eq!(list_marker_len("-"), 1);
        assert_eq!(list_marker_len("-a"), 0);
        assert_eq!(list_marker_len("1.5"), 0);
        assert_eq!(list_marker_len("a. b"), 0);
    }

    #[test]
    fn fences() {
        assert!(is_fence("```"));
        assert!(is_fence("   ~~~~ "));
        assert!(!is_fence("    ```"));
        assert!(!is_fence("``"));
        assert!(!is_fence("```rust"));
        assert!(!is_fence("``~"));
    }
}
