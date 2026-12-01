//! `cargo xtask check-spacing`: every padding, margin, gap and line height in the two view layers
//! comes from a design token, so it follows the user's text size (ADR-26).
//!
//! - CSS (`crates/ui/assets/app.css`): a `padding*`, `margin*`, `*gap` or `line-height` value may
//!   hold `var(--ot-…)`, `0`, `1px` (a hairline), `em`, `%` and unitless calc multipliers, but no
//!   other `px` length; a `line-height` (also after the `/` in a `font` shorthand) holds no number.
//! - SwiftUI (`native/apple/Shared`, `native/apple/App`): no `.padding(` (use `.otPadding`), and no
//!   number or bare `Tokens.Space` in a stack's `spacing:`, a `Spacer(minLength:` or a
//!   `.lineSpacing(`. `Tokens.swift` (generated) and `Spacing.swift` (the helpers) are exempt.

use std::fs;
use std::path::Path;

use anyhow::bail;

const CSS: &str = "crates/ui/assets/app.css";
const SWIFT_DIRS: &[&str] = &["native/apple/Shared", "native/apple/App"];
const SWIFT_EXEMPT: &[&str] = &["Tokens.swift", "Spacing.swift"];

pub(crate) fn run(root: &Path) -> anyhow::Result<()> {
    let mut problems = Vec::new();
    let css = fs::read_to_string(root.join(CSS))?;
    for (line, message) in check_css(&css) {
        problems.push(format!("{CSS}:{line}: {message}"));
    }
    for dir in SWIFT_DIRS {
        let mut files: Vec<_> = fs::read_dir(root.join(dir))?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "swift"))
            .collect();
        files.sort();
        for path in files {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if SWIFT_EXEMPT.contains(&name) {
                continue;
            }
            let source = fs::read_to_string(&path)?;
            for (line, message) in check_swift(&source) {
                problems.push(format!("{dir}/{name}:{line}: {message}"));
            }
        }
    }
    if !problems.is_empty() {
        for problem in &problems {
            eprintln!("error: {problem}");
        }
        bail!(
            "check-spacing: {} raw spacing value(s); use the --ot-space-*/--ot-line-height-* tokens \
             in CSS and otPadding/OTVStack/OTHStack/OTSpacer in SwiftUI (ADR-26)",
            problems.len()
        );
    }
    println!("check-spacing: every spacing value comes from a token");
    Ok(())
}

/// Problems in a stylesheet, as (line, message).
fn check_css(css: &str) -> Vec<(usize, String)> {
    let mut problems = Vec::new();
    let mut offset = 0;
    // Declarations end at `;` or `}`; a selector before `{` is dropped with its brace.
    for chunk in css.split_inclusive([';', '}']) {
        let start = offset;
        offset += chunk.len();
        let body_at = chunk.rfind('{').map_or(0, |brace| brace + 1);
        let body = &chunk[body_at..];
        let line = css[..start + body_at + body.len() - body.trim_start().len()]
            .matches('\n')
            .count()
            + 1;
        let declaration = strip_comments(body);
        let Some((property, value)) = declaration.split_once(':') else {
            continue;
        };
        let property = property.trim();
        let value = value.trim_end_matches([';', '}']).trim();
        let spacing = property.starts_with("padding")
            || property.starts_with("margin")
            || property.ends_with("gap");
        if spacing && let Some(length) = raw_px(value) {
            problems.push((line, format!("`{property}: {value}` uses a raw {length}")));
        } else if property == "line-height" && has_number(value) {
            problems.push((line, format!("`line-height: {value}` is not a token")));
        } else if property == "font"
            && let Some((_, rest)) = value.split_once('/')
            && let Some(height) = rest.split_whitespace().next()
            && has_number(height)
        {
            problems.push((
                line,
                format!("the line height in `font: {value}` is not a token"),
            ));
        }
    }
    problems
}

fn strip_comments(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find("/*") {
        out.push_str(&rest[..open]);
        match rest[open..].find("*/") {
            Some(close) => rest = &rest[open + close + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// `value` with every `var(…)` removed, so token names never count as numbers.
fn without_vars(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(open) = rest.find("var(") {
        out.push_str(&rest[..open]);
        let mut depth = 0;
        let mut end = rest.len();
        for (i, c) in rest[open + 3..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + 3 + i + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Each number in `value` (outside `var(…)`) with the unit that follows it.
fn numbers(value: &str) -> Vec<(String, String)> {
    let value = without_vars(value);
    let chars: Vec<char> = value.chars().collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let starts = chars[i].is_ascii_digit()
            || (chars[i] == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit));
        let in_word = i > 0 && chars[i - 1].is_ascii_alphabetic();
        if starts && !in_word {
            let begin = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            let number: String = chars[begin..i].iter().collect();
            let unit_begin = i;
            while i < chars.len() && (chars[i].is_ascii_alphabetic() || chars[i] == '%') {
                i += 1;
            }
            found.push((number, chars[unit_begin..i].iter().collect()));
        } else {
            i += 1;
        }
    }
    found
}

/// The first `px` length in `value` that is neither zero nor a 1px hairline.
fn raw_px(value: &str) -> Option<String> {
    numbers(value).into_iter().find_map(|(number, unit)| {
        let zero = number.trim_start_matches(['0', '.']).is_empty();
        (unit == "px" && !zero && number != "1").then(|| format!("{number}{unit}"))
    })
}

fn has_number(value: &str) -> bool {
    !numbers(value).is_empty()
}

/// Problems in a SwiftUI source file, as (line, message).
fn check_swift(source: &str) -> Vec<(usize, String)> {
    let mut problems = Vec::new();
    for (index, text) in source.lines().enumerate() {
        let line = index + 1;
        let code = text.split("//").next().unwrap_or(text);
        if code.contains(".padding(") {
            problems.push((
                line,
                "`.padding(` bypasses the text size; use `.otPadding`".into(),
            ));
        }
        for marker in ["spacing: ", "Spacer(minLength: ", ".lineSpacing("] {
            for (at, _) in code.match_indices(marker) {
                let argument = code[at + marker.len()..].trim_start_matches('-');
                let literal = argument.starts_with(|c: char| c.is_ascii_digit())
                    && !argument.starts_with("0)")
                    && !argument.starts_with("0,");
                if literal || argument.starts_with("Tokens.Space") {
                    problems.push((line, format!("`{}` is not a scaled token", code.trim())));
                }
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_tokens_zero_and_hairlines_pass() {
        let css = ".a { padding: var(--ot-space-sm) 0; margin: 0 0 1px; gap: var(--ot-space-xs); }\n\
                   .b { padding-left: calc(var(--ot-space-xl) * 1.5); margin-top: -1.5em; }\n\
                   .c { line-height: var(--ot-line-height-body); \
                   font: var(--ot-font-size-body) / var(--ot-line-height-body) system-ui; }";
        assert_eq!(check_css(css), vec![]);
    }

    #[test]
    fn css_raw_lengths_and_line_heights_fail() {
        let css = ".a {\n  padding: 3px var(--ot-space-md);\n}\n.b { gap: 2px; }\n\
                   .c { line-height: 1.4; }\n.d { font: 13px / 1.4 system-ui; }\n\
                   .e { margin-top: -4px; }";
        let lines: Vec<usize> = check_css(css).into_iter().map(|(line, _)| line).collect();
        assert_eq!(lines, vec![2, 4, 5, 6, 7]);
    }

    #[test]
    fn css_ignores_other_properties_and_comments() {
        let css = "/* padding: 4px */ .a { width: 188px; border: 1px solid red; font-size: 22px; }";
        assert_eq!(check_css(css), vec![]);
    }

    #[test]
    fn swift_helpers_pass() {
        let swift = "OTVStack(alignment: .leading, spacing: .sm) {\n\
                     VStack(spacing: 0) {\n\
                     HStack(spacing: -scale(.xs)) {\n\
                     .otPadding(.horizontal, .md)\n\
                     OTSpacer(minLength: .sm)\n\
                     .lineSpacing(max(0, extra))\n\
                     // .padding(4) in a comment";
        assert_eq!(check_swift(swift), vec![]);
    }

    #[test]
    fn swift_raw_values_fail() {
        let swift = ".padding(Tokens.Space.md)\n\
                     VStack(alignment: .leading, spacing: 2) {\n\
                     HStack(spacing: Tokens.Space.sm) {\n\
                     HStack(spacing: -Tokens.Space.xs) {\n\
                     Spacer(minLength: 8)\n\
                     .lineSpacing(4)";
        let lines: Vec<usize> = check_swift(swift)
            .into_iter()
            .map(|(line, _)| line)
            .collect();
        assert_eq!(lines, vec![1, 2, 3, 4, 5, 6]);
    }
}
