use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use super::*;
use crate::window::tests::window;

#[derive(Clone)]
struct Fake {
    role: &'static str,
    subrole: Attribute,
    name: String,
    value: String,
    children: Vec<u32>,
    fails: Option<Unread>,
}

/// Elements by number. One that is not there is made by `endless`, if set.
#[derive(Default)]
struct FakeTree {
    nodes: HashMap<u32, Fake>,
    endless: Option<fn(u32) -> Fake>,
    slow: Duration,
    /// The elements whose content was asked for.
    read: RefCell<Vec<u32>>,
}

impl FakeTree {
    fn new(nodes: impl IntoIterator<Item = (u32, Fake)>) -> Self {
        Self {
            nodes: nodes.into_iter().collect(),
            ..Self::default()
        }
    }

    fn get(&self, node: u32) -> Result<Fake, Unread> {
        std::thread::sleep(self.slow);
        let fake = self.nodes.get(&node).cloned();
        let fake = fake.or_else(|| self.endless.map(|make| make(node)));
        fake.ok_or(Unread::Element)
    }

    fn text(&self) -> WindowText {
        walk(self, 0, Instant::now() + Duration::from_secs(60))
    }
}

impl Tree for FakeTree {
    type Node = u32;

    fn kind(&self, node: &u32) -> Result<Kind, Unread> {
        let fake = self.get(*node)?;
        fake.fails.map_or(Ok(()), Err)?;
        Ok(Kind {
            role: Attribute::Is(fake.role.to_owned()),
            subrole: fake.subrole,
        })
    }

    fn content(&self, node: &u32) -> Result<Content<u32>, Unread> {
        self.read.borrow_mut().push(*node);
        let fake = self.get(*node)?;
        Ok(Content {
            name: fake.name,
            value: fake.value,
            children: fake.children,
        })
    }
}

fn node(role: &'static str, name: &str, value: &str, children: &[u32]) -> Fake {
    Fake {
        role,
        subrole: Attribute::Missing,
        name: name.to_owned(),
        value: value.to_owned(),
        children: children.to_vec(),
        fails: None,
    }
}

fn whole(text: &str) -> WindowText {
    WindowText {
        text: text.to_owned(),
        cut: false,
    }
}

#[test]
fn elements_with_a_name_or_a_value_are_lines_under_the_one_they_are_in() {
    let tree = FakeTree::new([
        (0, node("AXWindow", "Notes", "", &[1, 4])),
        // Says nothing: no line, and no step to the right.
        (1, node("AXGroup", "", " ", &[2, 3])),
        (2, node("AXPopUpButton", "Font", "Mono", &[])),
        (3, node("AXTextArea", "", "one\r\n\n  two\u{fffc}", &[])),
        (4, node("AXStaticText", "", "Saved", &[])),
    ]);
    assert_eq!(
        tree.text(),
        whole(
            "window \"Notes\"\n  pop up button \"Font\": Mono\n  text area:\n    one\n      two\n  \
             text: Saved"
        )
    );
}

#[test]
fn text_repeated_under_an_element_is_dropped_and_equal_cells_are_kept() {
    let tree = FakeTree::new([
        (0, node("AXWindow", "Report", "", &[1, 3, 5, 6])),
        (1, node("AXButton", "Save", "Save", &[2])),
        (2, node("AXStaticText", "", "Save", &[])),
        (3, node("AXTextArea", "", "a long line", &[4])),
        (4, node("AXStaticText", "", "long", &[])),
        (5, node("AXCell", "", "0", &[])),
        (6, node("AXCell", "", "0", &[])),
    ]);
    assert_eq!(
        tree.text(),
        whole(
            "window \"Report\"\n  button \"Save\"\n  text area: a long line\n  cell: 0\n  cell: 0"
        )
    );
}

#[test]
fn a_cycle_is_walked_once() {
    let tree = FakeTree::new([
        (0, node("AXWindow", "A", "", &[1])),
        (1, node("AXGroup", "B", "", &[0, 1, 2])),
        (2, node("AXButton", "C", "", &[1])),
    ]);
    assert_eq!(
        tree.text(),
        whole("window \"A\"\n  group \"B\"\n    button \"C\"")
    );
    assert_eq!(*tree.read.borrow(), [0, 1, 2]);
}

#[test]
fn a_very_deep_tree_stops_at_the_limit() {
    // As a cyclic tree looks when the app makes new elements at every turn.
    // Few of them have a name, or the text would be full first.
    let tree = FakeTree {
        endless: Some(|at| {
            let name = if at % 8 == 7 {
                format!("g{at}")
            } else {
                String::new()
            };
            node("AXGroup", &name, "", &[at + 1])
        }),
        ..FakeTree::default()
    };
    let text = tree.text();
    assert!(text.cut);
    assert_eq!(tree.read.borrow().len(), MAX_DEPTH);
    let last = text.text.lines().last().unwrap();
    assert_eq!(last.trim_start(), format!("group \"g{}\"", MAX_DEPTH - 1));
    assert_eq!(last.len() - last.trim_start().len(), 2 * MAX_INDENT);
}

#[test]
fn a_huge_tree_stops_at_the_limits() {
    let children: Vec<u32> = (1..200_000).collect();
    let mut tree = FakeTree::new([(0, node("AXTable", "", "", &children))]);
    tree.endless = Some(|_| node("AXCell", "", "", &[]));
    let text = tree.text();
    assert_eq!((text.text.as_str(), text.cut), ("", true));
    assert_eq!(tree.read.borrow().len(), MAX_NODES);

    tree.endless = Some(|at| node("AXCell", "", &format!("é{at}"), &[]));
    let text = tree.text();
    assert!(text.cut);
    assert_eq!(text.text.chars().count(), MAX_WINDOW_TEXT_CHARS);
}

#[test]
fn one_long_value_is_cut() {
    let long = "x".repeat(MAX_WINDOW_TEXT_CHARS * 3);
    let text = FakeTree::new([(0, node("AXTextArea", "", &long, &[]))]).text();
    assert!(text.cut);
    assert_eq!(text.text.len(), MAX_WINDOW_TEXT_CHARS);
}

#[test]
fn a_password_field_is_never_read() {
    let secure = |role, subrole| Fake {
        subrole,
        ..node(role, "Password", "hunter2", &[5])
    };
    let is = |text: &str| Attribute::Is(text.to_owned());
    let tree = FakeTree::new([
        (0, node("AXWindow", "Sign in", "", &[1, 2, 3, 4])),
        (1, secure("AXTextField", is("AXSecureTextField"))),
        (2, secure("AXSecureTextField", Attribute::Missing)),
        // It may be one: the app did not say.
        (3, secure("AXTextField", Attribute::Unknown)),
        (4, node("AXTextField", "User", "me", &[])),
        (5, node("AXStaticText", "", "hunter2", &[])),
    ]);
    assert_eq!(
        tree.text(),
        whole("window \"Sign in\"\n  text field \"User\": me")
    );
    // Not even asked for.
    assert_eq!(*tree.read.borrow(), [0, 4]);
}

#[test]
fn what_was_read_is_kept_when_the_app_or_the_time_gives_out() {
    let gone = |fails| Fake {
        fails: Some(fails),
        ..node("AXButton", "", "", &[])
    };
    let mut tree = FakeTree::new([
        (0, node("AXWindow", "A", "", &[1, 2])),
        (1, gone(Unread::Element)),
        (2, node("AXButton", "B", "", &[])),
    ]);
    let text = tree.text();
    assert_eq!(text.text, "window \"A\"\n  button \"B\"");
    assert!(text.cut);

    tree.nodes.insert(1, gone(Unread::App));
    assert_eq!(tree.text().text, "window \"A\"");

    let tree = FakeTree {
        endless: Some(|at| node("AXGroup", &format!("g{at}"), "", &[at + 1])),
        slow: Duration::from_millis(5),
        ..FakeTree::default()
    };
    let started = Instant::now();
    let text = walk(&tree, 0, started + Duration::from_millis(50));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(text.cut && text.text.starts_with("group \"g0\""));
}

#[test]
fn the_text_is_not_printed() {
    assert!(!format!("{:?}", whole("secret")).contains("secret"));
}

fn frame(title: &str, x: f64) -> Frame {
    Frame {
        title: title.to_owned(),
        x,
        y: 0.0,
        width: 800.0,
        height: 600.0,
    }
}

#[test]
fn the_captured_window_is_found_by_its_place_and_title() {
    let captured = window(1, 10);
    let title = "Window 1";
    let found = |frames: &[Frame]| matching(frames, &captured);
    assert_eq!(found(&[frame(title, 90.0), frame(title, 1.0)]), Some(1));
    assert_eq!(found(&[frame("Other", 0.0), frame(title, 0.0)]), Some(1));
    // Browsers add their name; some windows have no title in one of the two.
    assert_eq!(found(&[frame("Window 1 - Browser", 0.0)]), Some(0));
    assert_eq!(found(&[frame("", 0.0)]), Some(0));
}

#[test]
fn no_window_is_taken_when_none_matches_clearly() {
    let captured = window(1, 10);
    let title = "Window 1";
    let found = |frames: &[Frame]| matching(frames, &captured);
    assert_eq!(found(&[]), None);
    assert_eq!(found(&[frame(title, 30.0)]), None);
    assert_eq!(found(&[frame("Window 12", 0.0)]), None);
    assert_eq!(found(&[frame(title, 0.0), frame(title, 0.0)]), None);
    assert_eq!(found(&[frame("", 0.0), frame("Other", 0.0)]), None);
}
