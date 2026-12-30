//! The row of keys a phone's on-screen keyboard lacks (plan 01a2bf4e): Esc, Tab, a sticky Ctrl and
//! the arrows. What each one sends is decided here; the UI only draws them and says which cursor-key
//! mode the terminal is in.

/// A key of the row that sends bytes. Ctrl (which changes the next key, see [`with_control`]) and
/// Paste are the UI's own buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyRowKey {
    /// What the button shows.
    pub label: &'static str,
    /// Its name for a screen reader.
    pub name: &'static str,
    /// What it sends at a prompt.
    pub bytes: &'static [u8],
    /// What it sends while the program asked for application cursor keys (DECCKM), as vim and less do.
    pub application: &'static [u8],
    /// Drawn before the Ctrl button rather than after it.
    pub before_control: bool,
}

/// The row's keys, in the order they are drawn.
#[must_use]
pub fn key_row() -> Vec<KeyRowKey> {
    let key = |label, name, bytes, application, before_control| KeyRowKey {
        label,
        name,
        bytes,
        application,
        before_control,
    };
    vec![
        key("esc", "Escape", b"\x1b", b"\x1b", true),
        key("tab", "Tab", b"\t", b"\t", true),
        key("←", "Left arrow", b"\x1b[D", b"\x1bOD", false),
        key("↑", "Up arrow", b"\x1b[A", b"\x1bOA", false),
        key("↓", "Down arrow", b"\x1b[B", b"\x1bOB", false),
        key("→", "Right arrow", b"\x1b[C", b"\x1bOC", false),
    ]
}

/// What `typed` becomes with Ctrl held: one ASCII character becomes its control byte (`c` is ^C,
/// `[` is Esc, a space or `@` is NUL, `?` is Delete), an arrow the xterm sequence with the Ctrl modifier.
/// `None` when Ctrl changes nothing about it (a paste, a letter with no control byte).
#[must_use]
pub fn with_control(typed: &[u8]) -> Option<Vec<u8>> {
    match typed {
        [b'?'] => Some(vec![0x7f]),
        [b' '] => Some(vec![0]),
        [byte @ (b'@'..=b'_' | b'a'..=b'z')] => Some(vec![byte & 0x1f]),
        [0x1b, b'[' | b'O', arrow @ b'A'..=b'D'] => {
            Some(vec![0x1b, b'[', b'1', b';', b'5', *arrow])
        }
        _ => None,
    }
}

/// What a sticky Ctrl does to `data` on its way to the shell: the bytes to send, and whether Ctrl
/// stays pressed. One key uses it up. An answer the terminal itself gives a program (a cursor
/// report) is not a key: it passes unchanged and leaves Ctrl waiting.
#[must_use]
pub fn apply_sticky_control(data: Vec<u8>) -> (Vec<u8>, bool) {
    match with_control(&data) {
        Some(bytes) => (bytes, false),
        None => {
            let answer = data.len() > 1 && data.starts_with(b"\x1b");
            (data, answer)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> KeyRowKey {
        key_row()
            .into_iter()
            .find(|key| key.name == name)
            .expect("a key of the row")
    }

    #[test]
    fn escape_and_tab_send_the_same_in_either_mode() {
        for (name, bytes) in [("Escape", b"\x1b".as_slice()), ("Tab", b"\t")] {
            assert_eq!(key(name).bytes, bytes);
            assert_eq!(key(name).application, bytes);
        }
    }

    #[test]
    fn the_arrows_follow_the_cursor_key_mode() {
        for (name, letter) in [
            ("Up arrow", b'A'),
            ("Down arrow", b'B'),
            ("Right arrow", b'C'),
            ("Left arrow", b'D'),
        ] {
            assert_eq!(key(name).bytes, [0x1b, b'[', letter]);
            assert_eq!(key(name).application, [0x1b, b'O', letter]);
        }
    }

    #[test]
    fn control_makes_a_letter_its_control_byte_in_either_case() {
        assert_eq!(with_control(b"c"), Some(vec![3]));
        assert_eq!(with_control(b"C"), Some(vec![3]));
        assert_eq!(with_control(b"z"), Some(vec![26]));
        assert_eq!(with_control(b"["), Some(vec![27]));
        assert_eq!(with_control(b"_"), Some(vec![31]));
        assert_eq!(with_control(b" "), Some(vec![0]));
        assert_eq!(with_control(b"@"), Some(vec![0]));
        assert_eq!(with_control(b"?"), Some(vec![127]));
    }

    #[test]
    fn control_with_an_arrow_is_the_modified_sequence_in_either_mode() {
        assert_eq!(with_control(b"\x1b[C"), Some(b"\x1b[1;5C".to_vec()));
        assert_eq!(with_control(b"\x1bOD"), Some(b"\x1b[1;5D".to_vec()));
    }

    #[test]
    fn control_leaves_what_it_cannot_change() {
        for typed in ["5", "é", "ls -la", "{", ""] {
            assert_eq!(with_control(typed.as_bytes()), None, "{typed:?}");
        }
    }

    #[test]
    fn one_key_uses_the_sticky_control_up() {
        assert_eq!(apply_sticky_control(b"c".to_vec()), (vec![3], false));
        // A key Ctrl does nothing to is typed as it is, and Ctrl is let go.
        assert_eq!(apply_sticky_control(b"5".to_vec()), (b"5".to_vec(), false));
        assert_eq!(
            apply_sticky_control(b"pasted".to_vec()),
            (b"pasted".to_vec(), false)
        );
    }

    #[test]
    fn the_terminals_own_answers_do_not_use_the_sticky_control_up() {
        let report = b"\x1b[12;40R".to_vec();
        assert_eq!(apply_sticky_control(report.clone()), (report, true));
    }
}
