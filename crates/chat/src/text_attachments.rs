//! Text files attached to a turn, inlined into the prompt the driver receives (plan 01a27582).
//! The stored turn keeps the prompt as typed.

use std::path::Path;

/// One text attachment as a file-name line and a fenced block. The fence is longer than any
/// backtick run in the body, and carries the file's extension as its language hint.
#[must_use]
pub(crate) fn text_attachment_block(file_name: &str, body: &str) -> String {
    let longest = body
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    let lang = Path::new(file_name)
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_default();
    let body = body.strip_prefix('\u{feff}').unwrap_or(body);
    let newline = if body.ends_with('\n') { "" } else { "\n" };
    format!("{file_name}\n{fence}{lang}\n{body}{newline}{fence}")
}

/// The prompt followed by each text attachment's block, a blank line between. The prompt alone
/// when there are none.
#[must_use]
pub(crate) fn with_text_attachments(prompt: &str, blocks: &[String]) -> String {
    if blocks.is_empty() {
        return prompt.to_owned();
    }
    format!("{prompt}\n\n{}", blocks.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fences_the_body_with_the_name_and_language() {
        assert_eq!(
            text_attachment_block("main.rs", "fn main() {}\n"),
            "main.rs\n```rs\nfn main() {}\n```"
        );
        assert_eq!(text_attachment_block("notes", "hi"), "notes\n```\nhi\n```");
    }

    #[test]
    fn a_longer_fence_than_any_backtick_run_in_the_body() {
        let block = text_attachment_block("a.md", "```rust\nx\n```\n");
        assert!(block.starts_with("a.md\n````md\n"), "{block}");
        assert!(block.ends_with("\n````"), "{block}");
    }

    #[test]
    fn the_prompt_comes_first() {
        let blocks = vec!["a\n```\nx\n```".to_owned()];
        assert_eq!(
            with_text_attachments("look", &blocks),
            "look\n\na\n```\nx\n```"
        );
        assert_eq!(with_text_attachments("look", &[]), "look");
    }
}
