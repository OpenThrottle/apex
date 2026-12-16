//! The element picker (plan 01a27bad): the script that draws its overlay and describes the picked
//! element ([`PICK_SCRIPT`]), what it answers ([`PickedElement`]), and the stable CSS selector
//! built from that ([`css_selector`]).
//!
//! The script runs in a page both ways a Browser tab is drawn: `otd` runs it in an isolated world
//! of a streamed tab, the app in a native tab's own webview. Each answers the same description, so
//! the selector is built once, here, whichever drew the page.

use serde::{Deserialize, Serialize};

/// The picker's script, `(mode, x, y) => answer`: see `page_pick.js` for the modes.
pub const PICK_SCRIPT: &str = include_str!("page_pick.js");

/// How many steps of `tag:nth-of-type(n)` a selector holds below its anchor at most: past that it
/// keeps the nearest ones, which still find the element on most pages.
pub const MAX_SELECTOR_STEPS: usize = 6;

/// One element on the way from the picked one up to the document's root element (left out), as
/// the script describes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickStep {
    /// Lower-case tag name: `button`.
    pub tag: String,
    #[serde(default)]
    pub id: Option<String>,
    /// Its id finds it alone in the document.
    #[serde(default)]
    pub id_unique: bool,
    /// Its `data-testid`.
    #[serde(default)]
    pub test_id: Option<String>,
    /// Its `data-testid` finds it alone.
    #[serde(default)]
    pub test_id_unique: bool,
    /// Its place among its parent's children of its tag, from 1.
    pub nth: u32,
    /// How many of its parent's children have its tag.
    pub count: u32,
}

/// A rectangle in the page, in CSS pixels from the document's top left.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PickRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The script's `pick` answer: the element under the pointer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickedElement {
    pub url: String,
    /// The element first, then its ancestors.
    pub chain: Vec<PickStep>,
    /// Its rendered text, capped by the script.
    #[serde(default)]
    pub text: String,
    /// Its outer HTML, capped by the script.
    #[serde(default)]
    pub outer_html: String,
    /// Where it is in the document.
    pub rect: PickRect,
    /// Its part on screen, in document coordinates: what a crop takes. `None` when none of it is.
    #[serde(default)]
    pub clip: Option<PickRect>,
}

/// The script's `hover` answer: what the overlay labels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickHover {
    pub tag: String,
    pub width: u32,
    pub height: u32,
}

/// The script called as `mode` at (`x`, `y`): an expression for a page to evaluate.
#[must_use]
pub fn pick_expression(mode: &str, x: f64, y: f64) -> String {
    let mode = serde_json::to_string(mode).unwrap_or_else(|_| "\"clear\"".to_owned());
    let (x, y) = (finite(x), finite(y));
    format!("({})({mode}, {x}, {y})", PICK_SCRIPT.trim_end())
}

fn finite(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

/// A CSS selector that finds the element `chain` describes (the element first): its own id or
/// `data-testid` when either finds it alone; else a path of `>` steps down from the nearest
/// ancestor that has one (or from `body`), each `tag` or, among siblings of its tag,
/// `tag:nth-of-type(n)`. A path longer than [`MAX_SELECTOR_STEPS`] keeps its nearest steps.
#[must_use]
pub fn css_selector(chain: &[PickStep]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut anchored = false;
    for step in chain {
        if let Some(anchor) = anchor(step) {
            parts.push(anchor);
            anchored = true;
            break;
        }
        if step.tag == "body" || step.tag == "html" {
            parts.push(step.tag.clone());
            anchored = true;
            break;
        }
        parts.push(if step.count > 1 {
            format!("{}:nth-of-type({})", step.tag, step.nth)
        } else {
            step.tag.clone()
        });
    }
    if parts.is_empty() {
        return String::new();
    }
    // The anchor stays; the steps nearest the element are kept.
    let anchor = anchored.then(|| parts.pop()).flatten();
    if parts.len() > MAX_SELECTOR_STEPS {
        parts.truncate(MAX_SELECTOR_STEPS);
        let kept: Vec<String> = parts.into_iter().rev().collect();
        // Cut from the top: a descendant, not a child, of what is left above.
        return match anchor {
            Some(anchor) => format!("{anchor} {}", kept.join(" > ")),
            None => kept.join(" > "),
        };
    }
    let mut kept: Vec<String> = anchor.into_iter().collect();
    kept.extend(parts.into_iter().rev());
    kept.join(" > ")
}

/// `#id` or `[data-testid="…"]` when the step's own attribute finds it alone.
fn anchor(step: &PickStep) -> Option<String> {
    if step.id_unique
        && let Some(id) = step.id.as_deref().filter(|id| !id.is_empty())
    {
        return Some(if is_identifier(id) {
            format!("#{id}")
        } else {
            format!("[id=\"{}\"]", quoted(id))
        });
    }
    if step.test_id_unique
        && let Some(test_id) = step.test_id.as_deref().filter(|id| !id.is_empty())
    {
        return Some(format!("[data-testid=\"{}\"]", quoted(test_id)));
    }
    None
}

/// Whether `#value` is a valid selector as it is: an ASCII CSS identifier.
fn is_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let first_ok = match chars.next() {
        Some('-') => matches!(chars.clone().next(), Some(c) if c.is_ascii_alphabetic() || c == '_'),
        Some(c) => c.is_ascii_alphabetic() || c == '_',
        None => false,
    };
    first_ok
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `value` inside a double-quoted CSS string.
fn quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\a "),
            '\r' | '\0' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(tag: &str, nth: u32, count: u32) -> PickStep {
        PickStep {
            tag: tag.to_owned(),
            id: None,
            id_unique: false,
            test_id: None,
            test_id_unique: false,
            nth,
            count,
        }
    }

    fn with_id(tag: &str, id: &str, unique: bool) -> PickStep {
        PickStep {
            id: Some(id.to_owned()),
            id_unique: unique,
            ..step(tag, 1, 1)
        }
    }

    fn with_test_id(tag: &str, test_id: &str, unique: bool) -> PickStep {
        PickStep {
            test_id: Some(test_id.to_owned()),
            test_id_unique: unique,
            ..step(tag, 1, 1)
        }
    }

    #[test]
    fn an_element_with_a_unique_id_is_its_id() {
        let chain = [with_id("button", "submit", true), step("form", 1, 1)];
        assert_eq!(css_selector(&chain), "#submit");
    }

    #[test]
    fn a_unique_test_id_comes_next_and_an_id_that_is_not_unique_is_skipped() {
        let mut button = with_test_id("button", "sign-in", true);
        button.id = Some("dup".to_owned());
        assert_eq!(css_selector(&[button]), "[data-testid=\"sign-in\"]");
    }

    #[test]
    fn otherwise_a_short_nth_of_type_path_down_from_the_nearest_anchor() {
        let chain = [
            step("span", 2, 3),
            step("li", 1, 1),
            step("ul", 1, 2),
            with_test_id("nav", "main-nav", true),
            step("body", 1, 1),
        ];
        assert_eq!(
            css_selector(&chain),
            "[data-testid=\"main-nav\"] > ul:nth-of-type(1) > li > span:nth-of-type(2)"
        );
    }

    #[test]
    fn with_no_anchor_the_path_starts_at_body() {
        let chain = [step("p", 3, 4), step("main", 1, 1), step("body", 1, 1)];
        assert_eq!(css_selector(&chain), "body > main > p:nth-of-type(3)");
        assert_eq!(css_selector(&[step("body", 1, 1)]), "body");
    }

    #[test]
    fn an_id_or_test_id_that_is_not_an_identifier_is_quoted() {
        assert_eq!(
            css_selector(&[with_id("div", "1st:item", true)]),
            "[id=\"1st:item\"]"
        );
        assert_eq!(
            css_selector(&[with_test_id("div", "a\"b\\c", true)]),
            "[data-testid=\"a\\\"b\\\\c\"]"
        );
        assert_eq!(css_selector(&[with_id("div", "-x_1", true)]), "#-x_1");
        assert_eq!(css_selector(&[with_id("div", "--x", true)]), "[id=\"--x\"]");
    }

    #[test]
    fn a_deep_path_keeps_its_nearest_steps_below_the_anchor() {
        let mut chain: Vec<PickStep> = (0..10).map(|_| step("div", 2, 2)).collect();
        chain.push(with_id("section", "app", true));
        let selector = css_selector(&chain);
        assert_eq!(
            selector,
            format!(
                "#app {}",
                ["div:nth-of-type(2)"; MAX_SELECTOR_STEPS].join(" > ")
            )
        );
    }

    #[test]
    fn an_empty_chain_has_no_selector() {
        assert_eq!(css_selector(&[]), "");
    }

    #[test]
    fn the_script_answer_parses() {
        let json = r#"{"url":"http://localhost:3000/","chain":[{"tag":"button","id":"go","idUnique":true,"testId":null,"testIdUnique":false,"nth":1,"count":1}],"text":"Go","outerHtml":"<button id=\"go\">Go</button>","rect":{"x":10,"y":20.5,"width":80,"height":32},"clip":null}"#;
        let picked: PickedElement =
            serde_json::from_str(json).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(css_selector(&picked.chain), "#go");
        assert_eq!(picked.rect.y, 20.5);
        assert!(picked.clip.is_none());
    }

    #[test]
    fn the_expression_calls_the_script_with_its_mode_and_point() {
        let expression = pick_expression("hover", 12.5, f64::NAN);
        assert!(expression.starts_with('('), "{expression}");
        assert!(expression.contains("\n(mode, x, y) => {"), "{expression}");
        assert!(
            expression.ends_with(")(\"hover\", 12.5, 0)"),
            "{expression}"
        );
    }
}
