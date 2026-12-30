//! What a theme's own CSS may hold: anything that loads nothing (plan 01a2c5ba decision 10). The text
//! is read as tokens, as a browser reads it, so an escaped spelling (`@\69mport`) is the same word.

use cssparser::{ParseError, Parser, ParserInput, Token};

/// The largest CSS of a theme, in bytes.
pub const MAX_CSS_BYTES: usize = 64 * 1024;

/// How deep blocks and functions may nest. The check calls itself for each level.
const MAX_DEPTH: usize = 64;

/// The functions that load a file named by a plain string or by a variable, so that no `url()` need
/// show. `url()` has its own rule.
const LOADERS: [&str; 5] = ["image-set", "-webkit-image-set", "image", "src", "filter"];

/// Why a theme cannot have some CSS.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CssError {
    #[error("a theme can have at most 64 KiB of CSS, and this is {0} bytes")]
    TooLarge(usize),
    /// `line` counts from 1.
    #[error("line {line}: {problem}")]
    Refused { line: u32, problem: String },
}

type Walked<'i> = Result<(), ParseError<'i, CssError>>;

/// Checks that `css` loads nothing and cannot end the style element it is put in. CSS that is merely
/// wrong passes: a browser skips it.
///
/// # Errors
///
/// When it is over [`MAX_CSS_BYTES`], or for the first `@import`, `url()` other than `data:` or
/// `#id`, function that loads images by name, or `</style`.
pub fn check_css(css: &str) -> Result<(), CssError> {
    if css.len() > MAX_CSS_BYTES {
        return Err(CssError::TooLarge(css.len()));
    }
    // In comments and strings too: HTML looks for it in the raw text.
    if let Some(at) = css.to_ascii_lowercase().find("</style") {
        return Err(refused(line_at(css, at), "`</style` is not allowed"));
    }
    let mut input = ParserInput::new(css);
    walk(&mut Parser::new(&mut input), 0).map_err(|err| match err.kind {
        cssparser::ParseErrorKind::Custom(err) => err,
        cssparser::ParseErrorKind::Basic(_) => {
            refused(err.location.line + 1, "this cannot be read as CSS")
        }
    })
}

fn refused(line: u32, problem: impl Into<String>) -> CssError {
    CssError::Refused {
        line,
        problem: problem.into(),
    }
}

/// The line a byte is on, with CSS's line ends: `\n`, `\r\n`, `\r` and form feed.
fn line_at(css: &str, at: usize) -> u32 {
    let before = &css.as_bytes()[..at];
    let ends = before
        .iter()
        .enumerate()
        .filter(|&(i, &byte)| {
            matches!(byte, b'\n' | b'\x0C') || (byte == b'\r' && before.get(i + 1) != Some(&b'\n'))
        })
        .count();
    u32::try_from(ends + 1).unwrap_or(u32::MAX)
}

fn check_url(line: u32, url: &str) -> Result<(), CssError> {
    let url = url.trim();
    let data = url
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"));
    if data || (url.len() > 1 && url.starts_with('#')) {
        return Ok(());
    }
    Err(refused(
        line,
        "`url()` can only hold a `data:` URL or an `#id`: a theme's CSS cannot load files",
    ))
}

/// Every token up to the end of the block `parser` is in.
fn walk<'i>(parser: &mut Parser<'i, '_>, depth: usize) -> Walked<'i> {
    loop {
        let line = parser.current_source_location().line + 1;
        let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
            return Ok(());
        };
        let found = match &token {
            Token::AtKeyword(name) if name.eq_ignore_ascii_case("import") => Err(refused(
                line,
                "`@import` is not allowed: a theme's CSS cannot load files",
            )),
            Token::UnquotedUrl(url) => check_url(line, url),
            Token::BadUrl(_) => Err(refused(line, "this `url()` is not written correctly")),
            Token::Function(name) if LOADERS.iter().any(|f| name.eq_ignore_ascii_case(f)) => {
                Err(refused(
                    line,
                    format!(
                        "`{}()` is not allowed: a theme's CSS cannot load files",
                        name.to_ascii_lowercase()
                    ),
                ))
            }
            Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock
                if depth == MAX_DEPTH =>
            {
                Err(refused(line, "blocks are nested too deeply"))
            }
            _ => Ok(()),
        };
        found.map_err(|err| parser.new_custom_error(err))?;
        match &token {
            Token::Function(name) if name.eq_ignore_ascii_case("url") => {
                parser.parse_nested_block(|parser| {
                    let quoted = match parser.next() {
                        Ok(Token::QuotedString(url)) => check_url(line, url),
                        _ => Err(refused(line, "this `url()` is not written correctly")),
                    };
                    quoted.map_err(|err| parser.new_custom_error(err))?;
                    walk(parser, depth + 1)
                })?;
            }
            Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock => {
                parser.parse_nested_block(|parser| walk(parser, depth + 1))?;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The line `css` is refused on.
    fn line(css: &str) -> u32 {
        match check_css(css) {
            Err(CssError::Refused { line, .. }) => line,
            other => panic!("{css:?} gave {other:?}"),
        }
    }

    #[test]
    fn css_that_loads_nothing_passes() {
        for css in [
            "",
            "[data-slot=\"header\"] { color: red }\n@media (min-width: 10px) { a { b: c } }",
            "a { background: url(data:image/png;base64,AAAA) }",
            "a { background: url( \"DATA:image/svg+xml,<svg/>\" ) }",
            "a { mask: url(#shape); clip-path: url('#shape') }",
            "a { filter: blur(2px); color: color-mix(in srgb, red, blue) }",
            "/* @import url(https://x.test) */ a::before { content: '@import url(x)' }",
            "@font-face { font-family: x; src: local('Menlo'), url(data:font/woff2;base64,AA) }",
            // Wrong, and a browser skips it.
            "a { color: ; } } ] b { ( ",
        ] {
            assert_eq!(check_css(css), Ok(()), "{css}");
        }
    }

    #[test]
    fn imports_and_remote_files_are_refused_with_their_line() {
        for css in [
            "\n\n@import 'x.css';",
            "\n\n@IMPORT url(data:text/css,a);",
            "a {}\n\n@\\69mport 'x.css';",
            "a {}\n\n@\\000069 mport 'x.css';",
            "a {\n b: c;\n background: url(https://x.test/a.png) }",
            "a {\n b: c;\n background: url(\"//x.test/a.png\") }",
            "a {\n b: c;\n background: u\\72l(https://x.test/a.png) }",
            "a {\n b: c;\n background: \\75 rl('https://x.test/a.png') }",
            "a {\n b: c;\n background: url(\\68ttps://x.test/a.png) }",
            "a {\n b: c;\n background: url(/etc/a.png) }",
            "a {\n b: c;\n background: url() }",
            "a {\n b: c;\n background: url(#) }",
            "a {\n b: c;\n background: url(var(--x)) }",
            "a {\n b: c;\n background: url(a b) }",
            "a {\r\n b: c;\r --x: url(https://x.test) }",
            "a {\n b: c;\n background: image-set('x.png' 1x) }",
            "a {\n b: c;\n background: -webkit-image-set(url(data:,) 1x) }",
            "a {\n b: c;\n background: image\\2d set('x.png' 1x) }",
            "a {\n b: c;\n background: image('x.png') }",
            "a {\n b: c;\n background: src(var(--x)) }",
            "@supports (a: b) { @media all {\n a { b: [\n ( cross-fade(url(x.png), red) ) ] } } }",
            "/*\n*/\n@font-face { src: url(https://x.test/a.woff2) }",
        ] {
            assert_eq!(line(css), 3, "{css}");
        }
    }

    #[test]
    fn nothing_can_end_the_style_element() {
        assert_eq!(line("a {}\r\n/* </STYLE > */"), 2);
        assert_eq!(line("a::before { content: '</style><img>' }"), 1);
        assert_eq!(check_css("a::before { content: '<\\/style>' }"), Ok(()));
    }

    #[test]
    fn size_and_nesting_are_capped() {
        assert_eq!(check_css(&" ".repeat(MAX_CSS_BYTES)), Ok(()));
        assert_eq!(
            check_css(&" ".repeat(MAX_CSS_BYTES + 1)),
            Err(CssError::TooLarge(MAX_CSS_BYTES + 1))
        );
        assert_eq!(line(&"(".repeat(MAX_CSS_BYTES)), 1);
        assert_eq!(check_css(&"{".repeat(MAX_DEPTH)), Ok(()));
    }
}
