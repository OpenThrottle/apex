//! Broadcast mode (plan 01a2c5ba decision 16): what counts as sensitive text while the user shares
//! their screen. The page finds it with these patterns (`ot-ui`'s `assets/broadcast.js`), and [`mask`]
//! uses the same ones for text drawn outside the page: window titles and system notifications.
//!
//! The patterns are written once for two engines, the `regex` crate and the page's JavaScript, so they
//! keep to what both read the same way: no lookaround, no inline flags, no named groups.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::OnceLock;

use regex::{Regex, RegexBuilder};
use serde::Serialize;

/// One shape of sensitive text.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SensitivePattern {
    /// The expression. When its one group took part, only that is hidden, and it ends the match: the
    /// value after `password=`, not the word.
    pub source: &'static str,
    pub ignore_case: bool,
    /// What is hidden must hold a digit, which tells `fe80::1` from `add::bad`.
    pub needs_digit: bool,
    /// Text that every match holds, or "": the expression is run only on text that has it.
    pub hint: &'static str,
}

const fn exact(source: &'static str) -> SensitivePattern {
    SensitivePattern {
        source,
        ignore_case: false,
        needs_digit: false,
        hint: "",
    }
}

const fn any_case(source: &'static str) -> SensitivePattern {
    SensitivePattern {
        ignore_case: true,
        ..exact(source)
    }
}

const fn address(source: &'static str, hint: &'static str) -> SensitivePattern {
    SensitivePattern {
        needs_digit: true,
        hint,
        ..any_case(source)
    }
}

pub const SENSITIVE_PATTERNS: &[SensitivePattern] = &[
    // Email addresses.
    SensitivePattern {
        hint: "@",
        ..exact(r#"[^\s@<>()\[\]"'`,;:/\\=|]{1,64}@[\w-]+(?:\.[\w-]+)*\.[A-Za-z]{2,}"#)
    },
    // IPv4.
    address(
        r"\b(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)\b",
        ".",
    ),
    // IPv6: in full, shortened, and shortened at its start.
    address(r"\b(?:[\da-f]{1,4}:){7}[\da-f]{1,4}\b", ":"),
    address(
        r"\b[\da-f]{1,4}(?::[\da-f]{1,4}){0,6}::(?:[\da-f]{1,4}(?::[\da-f]{1,4}){0,6}\b)?",
        "::",
    ),
    address(
        r"(?:^|[^\w:])(::[\da-f]{1,4}(?::[\da-f]{1,4}){0,6})\b",
        "::",
    ),
    // Keys and tokens known by how they start.
    exact(
        r"\b(?:sk[-_]|rk_|gh[pousr]_|github_pat_|glpat-|xox[a-z]-|AIza|AKIA|ASIA|npm_|hf_)[\w-]{6,}",
    ),
    any_case(r#"\bbearer\s+["'`]?([\w.+/=~-]{6,})"#),
    // `api_key=…`, `"token": "…"`, `DB_PASSWORD: …`, `client_secret => …`.
    any_case(
        r#"(?:(?:api|access|secret|private|auth)[ _-]?key|token|passw(?:or)?d|passphrase|secret)(?:[_-][\w-]{0,32})?["'`\])]{0,3}\s{0,4}(?::=|=>|={1,3}|:)\s{0,4}("(?:[^"\\\n]|\\.)+"?|'(?:[^'\\\n]|\\.)+'?|`[^`\n]+`?|[^\s"'`:=]\S*)"#,
    ),
    // "The password is …".
    any_case(r"\b(?:password|passphrase|secret|api[ _-]?key)\s+is:?\s+(\S+)"),
    // `--token …`.
    any_case(r"--[\w-]{0,32}(?:token|password|passphrase|secret|api-?key)\s+([^\s-]\S*)"),
    // "password hunter2": without a sign between them, only a value with a digit.
    any_case(r"\b(?:password|passphrase|secret)\s+(\S*\d\S*)"),
    // Money, the currency first or last.
    any_case(
        r"(?:[$\u20ac\u00a3\u00a5\u20b9]|\b(?:USD|EUR|GBP|JPY|CHF|CAD|AUD|INR)\b)\s?\d[\d.,\u00a0\u202f]*(?:\s?(?:k|m|mn|bn|b|million|billion)\b)?",
    ),
    any_case(
        r"\b\d[\d.,\u00a0\u202f]{0,32}\s?(?:[$\u20ac\u00a3\u00a5\u20b9]|(?:USD|EUR|GBP|JPY|CHF|CAD|AUD|INR|dollars?|euros?|pounds?)\b)",
    ),
];

/// What stands in for hidden text outside the page.
pub const MASK: &str = "\u{2022}\u{2022}\u{2022}\u{2022}";

fn compiled() -> &'static [(Regex, SensitivePattern)] {
    static COMPILED: OnceLock<Vec<(Regex, SensitivePattern)>> = OnceLock::new();
    COMPILED.get_or_init(|| {
        SENSITIVE_PATTERNS
            .iter()
            .filter_map(|pattern| {
                // A test compiles every pattern, so none is left out here.
                RegexBuilder::new(pattern.source)
                    .case_insensitive(pattern.ignore_case)
                    .build()
                    .ok()
                    .map(|regex| (regex, *pattern))
            })
            .collect()
    })
}

/// The byte ranges of `text` to hide, in order and apart from each other.
#[must_use]
pub fn sensitive_ranges(text: &str) -> Vec<Range<usize>> {
    let mut found: Vec<Range<usize>> = compiled()
        .iter()
        .filter(|(_, pattern)| text.contains(pattern.hint))
        .flat_map(|(regex, pattern)| {
            regex.captures_iter(text).filter_map(|captures| {
                let hidden = captures.get(1).or_else(|| captures.get(0))?;
                (!pattern.needs_digit || hidden.as_str().contains(|c: char| c.is_ascii_digit()))
                    .then(|| hidden.range())
            })
        })
        .collect();
    found.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in found {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// `text` with every sensitive part replaced by [`MASK`].
#[must_use]
pub fn mask(text: &str) -> Cow<'_, str> {
    let ranges = sensitive_ranges(text);
    if ranges.is_empty() {
        return Cow::Borrowed(text);
    }
    let mut masked = String::with_capacity(text.len());
    let mut at = 0;
    for range in ranges {
        masked.push_str(&text[at..range.start]);
        masked.push_str(MASK);
        at = range.end;
    }
    masked.push_str(&text[at..]);
    Cow::Owned(masked)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` with each hidden part as `#`.
    fn hidden(text: &str) -> String {
        mask(text).replace(MASK, "#")
    }

    #[test]
    fn every_pattern_compiles() {
        assert_eq!(compiled().len(), SENSITIVE_PATTERNS.len());
    }

    #[test]
    fn each_listed_kind_is_hidden_and_the_words_around_it_are_not() {
        for (text, want) in [
            ("write to ada@example.com, please", "write to #, please"),
            (
                "J\u{f6}rg: j\u{f6}rg.b+x@mail.example.co.uk",
                "J\u{f6}rg: #",
            ),
            ("ssh root@10.0.0.12:22", "ssh root@#:22"),
            ("at 192.168.1.254.", "at #."),
            ("up on 2001:db8:0:1:2:3:4:5 now", "up on # now"),
            ("ping fe80::1ff:fe23:4567:890a", "ping #"),
            ("route 2001:db8::/32", "route #/32"),
            ("listens on [::1]:3000", "listens on [#]:3000"),
            ("key sk-ant-api03-abcDEF123 ok", "key # ok"),
            ("ghp_abcdefghijkl", "#"),
            ("github_pat_11ABCDEFG_x", "#"),
            ("glpat-abcdef123456", "#"),
            ("xoxb-1234-abcdef", "#"),
            ("AIzaSyA-1234567", "#"),
            ("AKIAIOSFODNN7EXAMPLE", "#"),
            ("npm_abcdefgh1234", "#"),
            ("hf_abcdefgh", "#"),
            (
                "Authorization: Bearer abc.def-123",
                "Authorization: Bearer #",
            ),
            ("api_key=abc", "api_key=#"),
            ("token: abc", "token: #"),
            (
                r#"{"password": "two words", "a": 1}"#,
                r#"{"password": #, "a": 1}"#,
            ),
            ("DB_PASSWORD='x\\'y z' ./run", "DB_PASSWORD=# ./run"),
            (
                "aws_secret_access_key = AbC/12+3",
                "aws_secret_access_key = #",
            ),
            ("client_secret => 'abc'", "client_secret => #"),
            ("the password is hunter", "the password is #"),
            ("password hunter2", "password #"),
            ("gh auth --with-token abc", "gh auth --with-token #"),
            ("paid $1,234.50 today", "paid # today"),
            ("about \u{20ac} 12.000 or 40 USD", "about # or #"),
            ("\u{a3}3.2 million raised", "# raised"),
        ] {
            assert_eq!(hidden(text), want, "{text}");
        }
    }

    #[test]
    fn ordinary_text_and_code_stay() {
        for text in [
            "Fix the flaky test in crates/app-core",
            "std::fs::read_to_string(path)",
            "foo::add(Face::Bad, a::b)",
            "at 10:20:30 on 2026-12-30",
            "react@18.2.0 and @types/node",
            "tokens used: 1,234 in 3 calls",
            "parse token::Kind and the secret word",
            "task-force-of-many, ask-me-anything",
            "version 1.2.3",
        ] {
            assert_eq!(mask(text), text);
        }
    }

    #[test]
    fn a_long_text_is_searched_in_linear_time() {
        let text = "a".repeat(200_000) + "@ " + &"password ".repeat(20_000);
        let started = std::time::Instant::now();
        let _ = sensitive_ranges(&text);
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    /// The bar over hidden text is in the theme's text colour (`app.css`).
    #[test]
    fn the_bar_shows_on_every_built_in_theme() {
        let catalogue = crate::ThemeCatalogue::built_in();
        for theme in catalogue.themes() {
            for side in crate::ThemeSide::ALL
                .into_iter()
                .filter(|side| theme.has(*side))
            {
                let color = |token| {
                    theme
                        .color(side, token)
                        .and_then(ot_themes::Color::from_hex)
                        .unwrap_or_else(|| panic!("{} has no {token}", theme.id))
                };
                for back in [
                    "surface",
                    "surface-raised",
                    "code-background",
                    "log-background",
                    "input-background",
                ] {
                    let contrast = color("text").contrast(color(back));
                    assert!(contrast >= 3.0, "{} {side:?} {back}: {contrast}", theme.id);
                }
            }
        }
    }
}
