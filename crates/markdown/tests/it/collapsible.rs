//! Collapsible sections: Linear's `+++` and GitHub's `<details>`.

use ot_markdown::{Block, Inline, parse, to_plain_text};

fn text(s: &str) -> Vec<Inline> {
    vec![Inline::Text { text: s.to_owned() }]
}

fn only_collapsible(source: &str) -> (Vec<Inline>, Vec<Block>) {
    let doc = parse(source);
    match doc.blocks.as_slice() {
        [Block::Collapsible { summary, children }] => (summary.clone(), children.clone()),
        other => panic!("expected one collapsible, got {other:?}"),
    }
}

#[test]
fn linear_form() {
    let (summary, children) = only_collapsible("+++ More info\nhidden text\n+++\n");
    assert_eq!(summary, text("More info"));
    assert_eq!(
        children,
        vec![Block::Paragraph {
            content: text("hidden text")
        }]
    );
}

#[test]
fn linear_form_holds_markdown_and_keeps_surrounding_text() {
    let doc = parse("before\n\n+++ **Steps**\n- one\n- two\n\n```rust\n+++\n```\n+++\n\nafter\n");
    assert_eq!(doc.blocks.len(), 3);
    let Block::Collapsible { summary, children } = &doc.blocks[1] else {
        panic!("{:?}", doc.blocks);
    };
    assert_eq!(
        summary,
        &vec![Inline::Strong {
            content: text("Steps")
        }]
    );
    assert!(matches!(children[0], Block::List { .. }));
    assert!(matches!(children[1], Block::Code { .. }));
    assert_eq!(to_plain_text(&doc), "before\nSteps\none\ntwo\n+++\nafter");
}

#[test]
fn details_form() {
    let (summary, children) = only_collapsible(
        "<details>\n<summary>Logs</summary>\n\nSome **bold** text\n\n- item\n\n</details>\n",
    );
    assert_eq!(summary, text("Logs"));
    assert!(matches!(children[0], Block::Paragraph { .. }));
    assert!(matches!(children[1], Block::List { .. }));
}

#[test]
fn details_open_and_one_line() {
    let (summary, children) =
        only_collapsible("<details open><summary>Title</summary>body</details>");
    assert_eq!(summary, text("Title"));
    assert_eq!(
        children,
        vec![Block::Paragraph {
            content: text("body")
        }]
    );
}

#[test]
fn nested_sections() {
    let (_, children) = only_collapsible("+++ Outer\n+++ Inner\ndeep\n+++\n+++\n");
    assert!(matches!(children.as_slice(), [Block::Collapsible { .. }]));
    let (_, children) = only_collapsible(
        "<details><summary>A</summary>\n<details><summary>B</summary>\nx\n</details>\n</details>",
    );
    assert!(matches!(children.as_slice(), [Block::Collapsible { .. }]));
}

#[test]
fn unclosed_stays_plain_text() {
    for source in [
        "+++ Title\ncontent\n",
        "<details><summary>T</summary>\ncontent\n",
    ] {
        let doc = parse(source);
        assert!(
            doc.blocks
                .iter()
                .all(|b| !matches!(b, Block::Collapsible { .. })),
            "{doc:?}"
        );
        assert_eq!(
            to_plain_text(&doc).replace('\n', " ").trim(),
            source.replace('\n', " ").trim()
        );
    }
}

#[test]
fn plain_text_keeps_summary_then_content() {
    let doc = parse("+++ Title\nbody\n+++");
    assert_eq!(to_plain_text(&doc), "Title\nbody");
}
