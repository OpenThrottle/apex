//! A window's accessibility tree as compact text: which window of the app is the captured one, and
//! the walk with its limits. Pure: the system's tree is behind [`Tree`].

use std::collections::HashSet;
use std::fmt;
use std::hash::Hash;
use std::time::Instant;

use ot_app_core::context_chips::MAX_WINDOW_TEXT_CHARS;

use crate::window::Window;

/// How deep the walk goes. Some apps answer a cyclic tree with new elements at every turn, which
/// the check for elements seen before does not catch.
const MAX_DEPTH: usize = 512;
/// How many elements it looks at.
const MAX_NODES: usize = 20_000;
/// How far a line is indented at most, in steps: deeper ones would be mostly spaces.
const MAX_INDENT: usize = 20;
/// How far apart, in points, the two systems may place the same window.
const NEAR: f64 = 2.0;

const SECURE: &str = "AXSecureTextField";

/// The text of a window.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct WindowText {
    pub(crate) text: String,
    /// The window has more than this.
    pub(crate) cut: bool,
}

// Not derived: it is what was on the user's screen.
impl fmt::Debug for WindowText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WindowText")
            .field("bytes", &self.text.len())
            .field("cut", &self.cut)
            .finish()
    }
}

/// Why an element was not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unread {
    /// It is gone, or broken: the others may still answer.
    Element,
    /// The app does not answer, or refuses: neither will the others.
    App,
}

/// One attribute of an element.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Attribute {
    Is(String),
    /// The element has none.
    Missing,
    /// It could not be told.
    Unknown,
}

impl Attribute {
    fn is(&self, text: &str) -> bool {
        matches!(self, Self::Is(is) if is == text)
    }
}

/// What an element is.
pub(crate) struct Kind {
    pub(crate) role: Attribute,
    pub(crate) subrole: Attribute,
}

impl Kind {
    /// Whether this is a password field, or may be one.
    fn secure(&self) -> bool {
        self.role.is(SECURE)
            || self.subrole.is(SECURE)
            || (self.subrole == Attribute::Unknown
                && (self.role.is("AXTextField") || self.role == Attribute::Unknown))
    }
}

/// What an element says.
pub(crate) struct Content<N> {
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) children: Vec<N>,
}

/// An accessibility tree. Each call may ask the app, and returns by the walk's deadline.
pub(crate) trait Tree {
    /// Equal for the same element.
    type Node: Clone + Eq + Hash;
    fn kind(&self, node: &Self::Node) -> Result<Kind, Unread>;
    /// Never called for a password field.
    fn content(&self, node: &Self::Node) -> Result<Content<Self::Node>, Unread>;
}

/// An element still to look at.
struct Next<N> {
    node: N,
    depth: usize,
    /// The line it is under, as an index in [`Walk::lines`].
    under: Option<usize>,
}

/// A line written, for those under it.
struct Line {
    indent: usize,
    name: String,
    value: String,
    under: Option<usize>,
}

/// The text of the tree under `root`, as far as it gets by `deadline`: a line for each element with
/// a name or a value, indented under the one it is in.
pub(crate) fn walk<T: Tree>(tree: &T, root: T::Node, deadline: Instant) -> WindowText {
    let mut out = Output::default();
    let mut lines: Vec<Line> = Vec::new();
    let mut seen = HashSet::new();
    let mut stack = vec![Next {
        node: root,
        depth: 0,
        under: None,
    }];
    // Not recursive: the app decides how deep its tree is.
    while let Some(Next { node, depth, under }) = stack.pop() {
        if seen.contains(&node) {
            continue;
        }
        if seen.len() >= MAX_NODES || depth >= MAX_DEPTH {
            out.cut = true;
            continue;
        }
        if Instant::now() >= deadline {
            out.cut = true;
            break;
        }
        seen.insert(node.clone());
        let read = tree.kind(&node).and_then(|kind| {
            // A scroll bar's value is a position, and its parts have no text.
            if kind.secure() || kind.role.is("AXScrollBar") {
                Ok(None)
            } else {
                tree.content(&node).map(|content| Some((kind, content)))
            }
        });
        let (kind, content) = match read {
            Ok(Some(read)) => read,
            Ok(None) => continue,
            Err(Unread::Element) => {
                out.cut = true;
                continue;
            }
            Err(Unread::App) => {
                out.cut = true;
                break;
            }
        };
        let line = line(&kind, &content, under, &lines);
        let under = match line {
            Some((role, line)) => {
                if !out.line(&role, &line) {
                    break;
                }
                lines.push(line);
                Some(lines.len() - 1)
            }
            None => under,
        };
        // The last is looked at first.
        let room = MAX_NODES.saturating_sub(seen.len());
        out.cut |= content.children.len() > room;
        stack.extend(
            content
                .children
                .into_iter()
                .take(room)
                .map(|node| Next {
                    node,
                    depth: depth + 1,
                    under,
                })
                .rev(),
        );
    }
    out.finish()
}

/// The line for an element, unless it says nothing that the lines it is under do not.
fn line<N>(
    kind: &Kind,
    content: &Content<N>,
    under: Option<usize>,
    lines: &[Line],
) -> Option<(String, Line)> {
    let mut name = one_line(&content.name);
    let mut value = clean(&content.value);
    if one_line(&value) == name {
        value.clear();
    }
    let plain = kind.role.is("AXStaticText");
    let mut above = under;
    let mut nearest = true;
    while let Some(line) = above.and_then(|at| lines.get(at)) {
        let repeats = |text: &str| {
            text == line.name
                || text == line.value
                // A text area or a link has its own text in pieces under it.
                || (plain && nearest && (line.name.contains(text) || line.value.contains(text)))
        };
        if repeats(&name) {
            name.clear();
        }
        if repeats(&value) {
            value.clear();
        }
        nearest = false;
        above = line.under;
    }
    if name.is_empty() && value.is_empty() {
        return None;
    }
    let indent = under
        .and_then(|at| lines.get(at))
        .map_or(0, |line| (line.indent + 1).min(MAX_INDENT));
    Some((
        role_words(&kind.role),
        Line {
            indent,
            name,
            value,
            under,
        },
    ))
}

/// `AXStaticText` as `text`, `AXPopUpButton` as `pop up button`.
fn role_words(role: &Attribute) -> String {
    let Attribute::Is(role) = role else {
        return "element".to_owned();
    };
    let role = role.strip_prefix("AX").unwrap_or(role);
    if role == "StaticText" {
        return "text".to_owned();
    }
    let mut words = String::new();
    for letter in one_line(role).chars().take(40) {
        if letter.is_uppercase() && !words.is_empty() {
            words.push(' ');
        }
        words.extend(letter.to_lowercase());
    }
    if words.is_empty() {
        words.push_str("element");
    }
    words
}

/// Without what stands for a picture or only steers the layout, and without empty lines.
fn clean(text: &str) -> String {
    // More than fits is cut later; an editor's whole file need not be gone through for that.
    let text: String = text
        .chars()
        .take(MAX_WINDOW_TEXT_CHARS * 2)
        .map(|letter| match letter {
            '\r' | '\u{2028}' | '\u{2029}' => '\n',
            other => other,
        })
        .filter(|letter| {
            !matches!(
                letter,
                '\u{fffc}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{feff}'
            ) && (!letter.is_control() || matches!(letter, '\n' | '\t'))
        })
        .collect();
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    match lines.as_slice() {
        [line] => line.trim().to_owned(),
        lines => lines.join("\n"),
    }
}

fn one_line(text: &str) -> String {
    clean(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The text so far, never longer than what a draft keeps.
#[derive(Default)]
struct Output {
    text: String,
    chars: usize,
    cut: bool,
}

impl Output {
    /// Add an element's line; false once the text is full.
    fn line(&mut self, role: &str, line: &Line) -> bool {
        let indent = "  ".repeat(line.indent);
        let mut text = format!("{indent}{role}");
        if !line.name.is_empty() {
            text.push_str(&format!(" \"{}\"", line.name));
        }
        if line.value.contains('\n') {
            text.push(':');
            for value in line.value.lines() {
                text.push_str(&format!("\n{indent}  {value}"));
            }
        } else if !line.value.is_empty() {
            text.push_str(&format!(": {}", line.value));
        }
        text.push('\n');
        let room = MAX_WINDOW_TEXT_CHARS - self.chars;
        let chars = text.chars().count();
        self.text.extend(text.chars().take(room));
        self.chars += chars.min(room);
        // The last line's end is not text.
        if chars > room + 1 {
            self.cut = true;
        }
        chars <= room
    }

    fn finish(mut self) -> WindowText {
        self.text.truncate(self.text.trim_end().len());
        WindowText {
            text: self.text,
            cut: self.cut,
        }
    }
}

/// A window as accessibility knows it.
#[derive(Clone)]
pub(crate) struct Frame {
    pub(crate) title: String,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

/// Which of the app's windows is `window`, by its place and its title; `None` when that is not
/// clear, as another window's text would be worse than none.
pub(crate) fn matching(frames: &[Frame], window: &Window) -> Option<usize> {
    let near = |a: f64, b: f64| (a - b).abs() <= NEAR;
    let placed: Vec<(usize, &str)> = frames
        .iter()
        .enumerate()
        .filter(|(_, frame)| {
            near(frame.x, window.x)
                && near(frame.y, window.y)
                && near(frame.width, window.width)
                && near(frame.height, window.height)
        })
        .map(|(at, frame)| (at, frame.title.trim()))
        .collect();
    let title = window.title.trim();
    let same: Vec<_> = placed.iter().filter(|(_, other)| *other == title).collect();
    match (same.as_slice(), placed.as_slice()) {
        ([(at, _)], _) => Some(*at),
        ([], [(at, other)]) if alike(title, other) => Some(*at),
        _ => None,
    }
}

/// Whether two titles may be one window's: one is missing, or goes on after a dash, as with the
/// app's name that browsers add for accessibility alone.
fn alike(a: &str, b: &str) -> bool {
    let goes_on = |long: &str, short: &str| {
        long.strip_prefix(short).is_some_and(|rest| {
            [" - ", " – ", " — "]
                .iter()
                .any(|dash| rest.starts_with(dash))
        })
    };
    a.is_empty() || b.is_empty() || goes_on(a, b) || goes_on(b, a)
}

#[cfg(test)]
mod tests;
