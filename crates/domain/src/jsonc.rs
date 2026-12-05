//! Stripping JSONC (JSON with comments and trailing commas, as VS Code writes it) down to JSON
//! (OT plan a2a61f62). Pure text in, text out.

/// Remove `//` and `/* */` comments (strings are left alone) and trailing commas from JSONC.
pub fn strip_jsonc(text: &str) -> String {
    let without_comments = strip_comments(text);
    strip_trailing_commas(&without_comments)
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                '\\' => {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                }
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut previous = '\0';
                for next in chars.by_ref() {
                    if previous == '*' && next == '/' {
                        break;
                    }
                    previous = next;
                }
                // A comment separates tokens like whitespace does.
                out.push(' ');
            }
            _ => out.push(c),
        }
    }
    out
}

fn strip_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(next) = chars.get(i + 1) {
                    out.push(*next);
                    i += 1;
                }
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == ',' {
            let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
            if !matches!(next, Some(']' | '}')) {
                out.push(c);
            }
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn comments_and_trailing_commas_are_removed() {
        let text = r#"{
            // a line comment
            "folders": [ /* inline */ {"path": "a",}, {"path": "b"}, ],
            "settings": {"x": 1,},
        }"#;
        let value: Value = serde_json::from_str(&strip_jsonc(text)).expect("valid");
        assert_eq!(value["folders"].as_array().map(Vec::len), Some(2));
        assert_eq!(value["settings"]["x"], 1);
    }

    #[test]
    fn strings_that_look_like_comments_or_commas_are_kept() {
        let text = r#"{"url": "http://x/*y*/", "s": "a,]", "e": "q\"//z", }"#;
        let value: Value = serde_json::from_str(&strip_jsonc(text)).expect("valid");
        assert_eq!(value["url"], "http://x/*y*/");
        assert_eq!(value["s"], "a,]");
        assert_eq!(value["e"], "q\"//z");
    }

    #[test]
    fn an_unterminated_comment_is_dropped_not_fatal() {
        assert_eq!(strip_jsonc("{} /* never closed").trim(), "{}");
        assert_eq!(strip_jsonc("{} // no newline").trim(), "{}");
    }
}
