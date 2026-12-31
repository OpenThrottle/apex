//! A chord as a menu shows it: `cmd+alt+r` as "⌥⌘R".

use ot_client::domain::ActionShortcut;

/// The chord in the symbols a menu uses, modifiers in the system's order (⌃⌥⇧⌘) then the key.
#[must_use]
pub fn shortcut_hint(shortcut: &ActionShortcut) -> String {
    let mut text = String::new();
    if shortcut.ctrl() {
        text.push('⌃');
    }
    if shortcut.alt() {
        text.push('⌥');
    }
    if shortcut.shift() {
        text.push('⇧');
    }
    text.push('⌘');
    text.push_str(&key_label(shortcut.key()));
    text
}

/// A key's name as a menu shows it: `bracketleft` as "[".
pub(crate) fn key_label(key: &str) -> String {
    match key {
        "space" => "Space",
        "enter" => "↩",
        "tab" => "⇥",
        "escape" => "⎋",
        "up" => "↑",
        "down" => "↓",
        "left" => "←",
        "right" => "→",
        "minus" => "-",
        "equal" => "=",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "semicolon" => ";",
        "quote" => "'",
        "backslash" => "\\",
        "bracketleft" => "[",
        "bracketright" => "]",
        "backquote" => "`",
        other => return other.to_uppercase(),
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chord_reads_as_menu_symbols() -> Result<(), ot_client::domain::ShortcutError> {
        let hint = |text: &str| text.parse::<ActionShortcut>().map(|s| shortcut_hint(&s));
        assert_eq!(hint("cmd+alt+r")?, "⌥⌘R");
        assert_eq!(hint("shift+cmd+ctrl+alt+f5")?, "⌃⌥⇧⌘F5");
        assert_eq!(hint("cmd+alt+bracketleft")?, "⌥⌘[");
        assert_eq!(hint("cmd+alt+space")?, "⌥⌘Space");
        Ok(())
    }
}
