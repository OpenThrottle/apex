//! One formula's TeX as MathML, with pulldown-latex.
//!
//! The result is the only markup a page takes as HTML from text somebody else wrote, so nothing
//! rests on the library escaping well: [`is_plain_mathml`] reads back what it wrote and refuses
//! anything but the MathML elements, attributes and values it is known to write.

use std::thread;

use pulldown_latex::config::DisplayMode;
use pulldown_latex::event::Content;
use pulldown_latex::{Event, Parser, RenderConfig, Storage, push_mathml};

/// The longest TeX typeset, in bytes.
pub const MAX_TEX_BYTES: usize = 8 * 1024;
/// The deepest groups nest.
pub const MAX_MATH_DEPTH: usize = 48;
/// The most commands one formula has. The library calls itself for a command that is another's
/// argument (`\sqrt\sqrt\sqrt x`), so this bounds its stack.
const MAX_COMMANDS: usize = 1_000;
/// Room for [`MAX_COMMANDS`] calls, unoptimised. Only what is used is ever backed by memory.
const STACK_BYTES: usize = 128 * 1024 * 1024;
/// The deepest the written elements nest: a group is a few of them.
const MAX_ELEMENT_DEPTH: usize = MAX_MATH_DEPTH * 4;

/// What defines a macro. Refused: a macro writes commands [`MAX_COMMANDS`] cannot count.
const DEFINITIONS: [&str; 9] = [
    "def",
    "edef",
    "futurelet",
    "gdef",
    "let",
    "newcommand",
    "providecommand",
    "renewcommand",
    "xdef",
];

const TOO_LONG: &str = "This formula is too long to typeset";
const FAILED: &str = "This formula cannot be typeset";

/// `tex` as a `<math>` element, or a short reason why it cannot be typeset. `display` is math on
/// its own line. The markup holds nothing but MathML: text from the TeX is always escaped.
///
/// # Errors
/// When the TeX is not valid, uses something unknown, or is too long or nested too deep.
pub fn to_mathml(tex: &str, display: bool) -> Result<String, String> {
    if tex.len() > MAX_TEX_BYTES {
        return Err(TOO_LONG.to_owned());
    }
    let tex = &*in_known_commands(tex);
    if tex.matches('\\').count() > MAX_COMMANDS {
        return Err(TOO_LONG.to_owned());
    }
    if brace_depth(tex) > MAX_MATH_DEPTH {
        return Err("This formula is nested too deep to typeset".to_owned());
    }
    if defines_a_macro(tex) {
        return Err(format!("{FAILED}: it defines a macro"));
    }
    // A thread of its own for the stack, and for the panics the library has for its internal errors:
    // one formula must not take the app down.
    let written = thread::scope(|scope| {
        thread::Builder::new()
            .name("ot-math".to_owned())
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, || write(tex, display))
            .map_err(|_| FAILED.to_owned())?
            .join()
            .unwrap_or_else(|_| Err(FAILED.to_owned()))
    })?;
    if is_plain_mathml(&written) {
        Ok(written)
    } else {
        Err(FAILED.to_owned())
    }
}

fn write(tex: &str, display: bool) -> Result<String, String> {
    let storage = Storage::new();
    let mut events = Vec::new();
    for event in Parser::new(tex, &storage) {
        let event = event.map_err(|error| reason(&error))?;
        // Written as they are, so markup in one would be markup.
        if let Event::Content(Content::Function(text) | Content::Number(text)) = event
            && text.contains(['<', '>', '&'])
        {
            return Err(FAILED.to_owned());
        }
        events.push(event);
    }
    let config = RenderConfig {
        display_mode: if display {
            DisplayMode::Block
        } else {
            DisplayMode::Inline
        },
        ..RenderConfig::default()
    };
    let mut out = String::new();
    let events = events.into_iter().map(Ok::<_, std::fmt::Error>);
    push_mathml(&mut out, events, config).map_err(|_| FAILED.to_owned())?;
    Ok(with_working_scripts(escape_symbols(out)))
}

/// The library writes a `<`, `>` or `&` that is a symbol of its own unescaped, always as the first
/// thing in its element: `<mo><</mo>`.
fn escape_symbols(mut html: String) -> String {
    for (symbol, escaped) in [('&', "&amp;"), ('<', "&lt;"), ('>', "&gt;")] {
        // Before the closing tag, or before the stroke that negates it.
        for after in ["</", "\u{338}"] {
            let raw = format!(">{symbol}{after}");
            if html.contains(&raw) {
                html = html.replace(&raw, &format!(">{escaped}{after}"));
            }
        }
    }
    html
}

/// `tex` with the common commands the library lacks written in ones it has: `\boxed{x}` as a table
/// of one ruled cell, `\tag{1}` as text after the formula, and other names for a font.
fn in_known_commands(tex: &str) -> String {
    let mut out = String::with_capacity(tex.len());
    // What closes each open group.
    let mut open = Vec::new();
    let mut rest = tex;
    while let Some(at) = rest.find(['\\', '{', '}']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix('{') {
            out.push('{');
            open.push("}");
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix('}') {
            out.push_str(open.pop().unwrap_or("}"));
            rest = after;
            continue;
        }
        let command = &rest[1..];
        let letters = command.bytes().take_while(u8::is_ascii_alphabetic).count();
        let len = letters.max(command.chars().next().map_or(0, char::len_utf8));
        let (name, after) = command.split_at(len);
        let group = after.trim_start().strip_prefix('{');
        rest = after;
        match (name, group) {
            ("boxed", Some(group)) => {
                out.push_str("\\begin{array}{|c|}\\hline ");
                open.push("\\\\\\hline\\end{array}");
                rest = group;
            }
            ("tag", Some(group)) => {
                out.push_str("\\qquad\\text{(");
                open.push(")}");
                rest = group;
            }
            ("bm", _) => out.push_str("\\boldsymbol"),
            ("mathscr", _) => out.push_str("\\mathcal"),
            ("mathbbm" | "Bbb", _) => out.push_str("\\mathbb"),
            ("mbox", _) => out.push_str("\\text"),
            _ => {
                out.push('\\');
                out.push_str(name);
            }
        }
    }
    out.push_str(rest);
    out
}

/// Two things the library writes that a page draws wrong. The space before a function name with
/// something under or beside it (`+ \lim_{x \to 0}`) goes inside the script, where it counts as the
/// base; and an accent is an identifier, so a line over several letters does not stretch over them.
fn with_working_scripts(mut html: String) -> String {
    const SPACE: &str = "<mspace width=\"0.1667em\" />";
    for script in ["munder", "mover", "munderover", "msub", "msup", "msubsup"] {
        let written = format!("<{script}>{SPACE}<mi>");
        if !html.contains(&written) {
            continue;
        }
        let mut parts = html.split(&written);
        let mut out = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            // One letter is a variable under a space someone wrote: `\,_x`.
            let name = part.split('<').next().unwrap_or_default();
            if name.chars().count() > 1 {
                out.push_str(&format!("{SPACE}<{script}><mi>"));
            } else {
                out.push_str(&written);
            }
            out.push_str(part);
        }
        html = out;
    }
    for (accent, attributes) in [
        ('\u{203e}', "class=\"bar\" stretchy=\"true\""),
        ('^', "stretchy=\"false\""),
        ('~', "stretchy=\"false\""),
    ] {
        let written = format!("<mi>{accent}</mi></mover>");
        if html.contains(&written) {
            let operator = format!("<mo {attributes}>{accent}</mo></mover>");
            html = html.replace(&written, &operator);
        }
    }
    html
}

fn defines_a_macro(tex: &str) -> bool {
    tex.split('\\').skip(1).any(|command| {
        let name = command.bytes().take_while(u8::is_ascii_alphabetic).count();
        DEFINITIONS.contains(&&command[..name])
    })
}

/// The parser's reason, without the drawing of the source it adds under it.
fn reason(error: &pulldown_latex::ParserError) -> String {
    let error = error.to_string();
    let line = error.lines().next().unwrap_or_default();
    let line = line.strip_prefix("parsing error: ").unwrap_or(line);
    format!("{FAILED}: {line}")
}

fn brace_depth(tex: &str) -> usize {
    let (mut depth, mut deepest) = (0_usize, 0);
    for byte in tex.bytes() {
        match byte {
            b'{' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

const ELEMENTS: [&str; 20] = [
    "math",
    "mfrac",
    "mi",
    "mn",
    "mo",
    "mover",
    "mroot",
    "mrow",
    "mspace",
    "msqrt",
    "mstyle",
    "msub",
    "msubsup",
    "msup",
    "mtable",
    "mtd",
    "mtext",
    "mtr",
    "munder",
    "munderover",
];

const ATTRIBUTES: [&str; 16] = [
    "class",
    "depth",
    "display",
    "displaystyle",
    "height",
    "largeop",
    "linethickness",
    "mathvariant",
    "maxsize",
    "minsize",
    "movablelimits",
    "scriptlevel",
    "stretchy",
    "style",
    "symmetric",
    "width",
];

const STYLES: [&str; 6] = [
    "background-color",
    "border",
    "color",
    "height",
    "margin-left",
    "padding",
];

/// Whether `html` is one `<math>` element holding only MathML: known elements, properly nested and
/// no deeper than [`MAX_ELEMENT_DEPTH`]; known attributes with plain values; escaped text.
fn is_plain_mathml(html: &str) -> bool {
    let mut open: Vec<&str> = Vec::new();
    let mut rest = html;
    let mut started = false;
    while !rest.is_empty() {
        if !rest.starts_with('<') {
            let end = rest.find('<').unwrap_or(rest.len());
            if open.is_empty() || !is_escaped_text(&rest[..end]) {
                return false;
            }
            rest = &rest[end..];
            continue;
        }
        let Some((tag, after)) = rest[1..].split_once('>') else {
            return false;
        };
        rest = after;
        if let Some(name) = tag.strip_prefix('/') {
            if open.pop() != Some(name) {
                return false;
            }
            continue;
        }
        let (tag, empty) = match tag.strip_suffix('/') {
            Some(tag) => (tag, true),
            None => (tag, false),
        };
        let name = &tag[..tag.find(' ').unwrap_or(tag.len())];
        // One root, and it is `math`.
        if !ELEMENTS.contains(&name)
            || (name == "math") != open.is_empty()
            || (started && open.is_empty())
        {
            return false;
        }
        if !are_plain_attributes(&tag[name.len()..]) {
            return false;
        }
        started = true;
        if !empty {
            open.push(name);
            if open.len() > MAX_ELEMENT_DEPTH {
                return false;
            }
        }
    }
    started && open.is_empty()
}

fn is_escaped_text(text: &str) -> bool {
    !text.contains('>')
        && text.match_indices('&').all(|(at, _)| {
            ["&amp;", "&lt;", "&gt;", "&nbsp;"]
                .iter()
                .any(|entity| text[at..].starts_with(entity))
        })
}

/// ` name="value"…`, each known and plain. The library leaves out the space between some.
fn are_plain_attributes(attributes: &str) -> bool {
    let mut rest = attributes.trim_start();
    while !rest.is_empty() {
        let Some((name, after)) = rest.split_once("=\"") else {
            return false;
        };
        let Some((value, after)) = after.split_once('"') else {
            return false;
        };
        let plain = value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " .;:()%-".contains(c));
        let styled = name != "style"
            || value.split(';').all(|rule| {
                rule.split_once(':')
                    .is_some_and(|(property, _)| STYLES.contains(&property.trim()))
                    && !rule.contains("url")
            });
        if !ATTRIBUTES.contains(&name) || !plain || !styled {
            return false;
        }
        rest = after.trim_start();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_mathml_passes() {
        for good in [
            "<math display=\"inline\"><mi>x</mi></math>",
            "<math><mo symmetric=\"true\"minsize=\"1.2em\">(</mo><mspace width=\"1em\" /></math>",
            "<math><mtext>a &lt;b&gt;&nbsp;&amp;</mtext></math>",
            "<math><mi style=\"color: rgb(1 2 3); border: 0.06em solid rgb(0 0 0)\">x</mi></math>",
        ] {
            assert!(is_plain_mathml(good), "{good}");
        }
        for bad in [
            "",
            "x",
            "<math><mi>x</math>",
            "<math></math><math></math>",
            "<math></math>x",
            "<mi>x</mi>",
            "<math><math></math></math>",
            "<math><script>x</script></math>",
            "<math><img src=\"x\" /></math>",
            "<math><mi onclick=\"x\">x</mi></math>",
            "<math><mi href=\"x\">x</mi></math>",
            "<math><mi class=\"a&quot;\">x</mi></math>",
            "<math><mi class='a'>x</mi></math>",
            "<math><mi class=x>x</mi></math>",
            "<math><mi style=\"background: url(x)\">x</mi></math>",
            "<math><mi style=\"position: fixed\">x</mi></math>",
            "<math><mi>&#60;</mi></math>",
            "<math><mi>a > b</mi></math>",
            "<math><!-- x --></math>",
            "<math><mi",
        ] {
            assert!(!is_plain_mathml(bad), "{bad}");
        }
    }
}
