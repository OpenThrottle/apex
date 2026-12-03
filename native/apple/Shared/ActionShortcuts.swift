// Project-action shortcuts (plan 69db36ec), macOS only. Cmd plus another modifier and a key is an
// action's chord: it goes to app-core as `runActionShortcut` in the canonical form
// `cmd[+ctrl][+alt][+shift]+key`, and only when it is one of `AppView.actionChords`, so every
// other chord stays with the menu or the focused field. A local key monitor sees the key before
// the menu does, and uses it up only for a chord an action has.

#if os(macOS)
import AppKit
import SwiftUI

/// The canonical chord for a key press, or nil when it is not one: Cmd and at least one of Ctrl,
/// Option or Shift, with a key app-core's shortcut grammar names. The key is the physical one, so
/// Option's alternate characters do not change the chord.
func actionChord(keyCode: UInt16, modifiers: NSEvent.ModifierFlags) -> String? {
    let held = modifiers.intersection([.command, .control, .option, .shift])
    guard held.contains(.command), held != .command, let key = chordKeys[keyCode] else { return nil }
    return ["cmd", held.contains(.control) ? "ctrl" : nil, held.contains(.option) ? "alt" : nil,
            held.contains(.shift) ? "shift" : nil, key]
        .compactMap { $0 }
        .joined(separator: "+")
}

/// macOS virtual key codes (ANSI layout) to the key names of the chord grammar.
private let chordKeys: [UInt16: String] = [
    0: "a", 1: "s", 2: "d", 3: "f", 4: "h", 5: "g", 6: "z", 7: "x", 8: "c", 9: "v", 11: "b",
    12: "q", 13: "w", 14: "e", 15: "r", 16: "y", 17: "t", 31: "o", 32: "u", 34: "i", 35: "p",
    37: "l", 38: "j", 40: "k", 45: "n", 46: "m",
    18: "1", 19: "2", 20: "3", 21: "4", 23: "5", 22: "6", 26: "7", 28: "8", 25: "9", 29: "0",
    24: "equal", 27: "minus", 30: "bracketright", 33: "bracketleft", 39: "quote", 41: "semicolon",
    42: "backslash", 43: "comma", 44: "slash", 47: "period", 50: "backquote",
    36: "enter", 48: "tab", 49: "space", 53: "escape",
    123: "left", 124: "right", 125: "down", 126: "up",
    122: "f1", 120: "f2", 99: "f3", 118: "f4", 96: "f5", 97: "f6", 98: "f7", 100: "f8", 101: "f9",
    109: "f10", 103: "f11", 111: "f12", 105: "f13", 107: "f14", 113: "f15", 106: "f16", 64: "f17",
    79: "f18", 80: "f19", 90: "f20",
]

struct ActionChordKeys: ViewModifier {
    let model: AppModel
    @State private var monitor: Any?

    func body(content: Content) -> some View {
        content
            .onAppear {
                guard monitor == nil else { return }
                monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
                    MainActor.assumeIsolated { handle(event) ? nil : event }
                }
            }
            .onDisappear {
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
            }
    }

    /// Whether `event` ran an action (and is used up).
    @MainActor
    private func handle(_ event: NSEvent) -> Bool {
        guard let chord = actionChord(keyCode: event.keyCode, modifiers: event.modifierFlags),
              model.view?.actionChords.contains(chord) == true
        else { return false }
        model.send(.runActionShortcut(chord: chord))
        // Shift or Option with an arrow moves or selects by word and line in a text field: the
        // field keeps the key, and the action still runs.
        let arrow = [123, 124, 125, 126].contains(event.keyCode)
        return !(arrow && event.window?.firstResponder is NSText)
    }
}
#endif
