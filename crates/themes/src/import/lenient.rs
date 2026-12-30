//! JSON as VS Code writes it: with comments and trailing commas.

/// `text` as strict JSON. Comments and trailing commas become spaces and line breaks stay, so an
/// error names the line it is on in the original.
pub(super) fn strict_json(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    without_trailing_commas(&without_comments(text))
}

/// Copies a string literal, its opening quote already read, up to and with its closing quote.
fn copy_string(chars: &mut impl Iterator<Item = char>, out: &mut String) {
    while let Some(c) = chars.next() {
        out.push(c);
        match c {
            '\\' => out.extend(chars.next()),
            '"' => return,
            _ => {}
        }
    }
}

fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('"', _) => {
                out.push(c);
                copy_string(&mut chars, &mut out);
            }
            ('/', Some('/')) => while chars.next_if(|c| *c != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                out.push(' ');
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    if c == '\n' {
                        out.push(c);
                    }
                    last = c;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

fn without_trailing_commas(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        out.push(c);
        match c {
            '"' => copy_string(&mut chars, &mut out),
            ',' if chars.as_str().trim_start().starts_with(['}', ']']) => {
                out.pop();
                out.push(' ');
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn comments_and_trailing_commas_go_and_strings_stay() {
        let text = "\u{feff}{ // one, \"two\"\n \"a\": \"// no, /* no */ ,]\", /* b\n, */ \"q\": \"\\\"/*\",\n \"c\": [1, 2, /* end */ ], }";
        let value: Value = serde_json::from_str(&strict_json(text)).unwrap();
        assert_eq!(
            value,
            json!({ "a": "// no, /* no */ ,]", "q": "\"/*", "c": [1, 2] })
        );
    }

    #[test]
    fn an_error_is_on_the_line_of_the_original() {
        let error = serde_json::from_str::<Value>(&strict_json("{\n/* a\nb */\n\"x\": oops }"))
            .unwrap_err();
        assert_eq!(error.line(), 4);
    }

    #[test]
    fn what_never_ends_is_no_trouble() {
        for text in ["/*", "\"\\", "//", "[1,", "/"] {
            assert!(serde_json::from_str::<Value>(&strict_json(text)).is_err());
        }
    }
}
