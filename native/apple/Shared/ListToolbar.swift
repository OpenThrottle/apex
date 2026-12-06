// The parts of a list page's in-page toolbar (Plans, Threads): the title filter field, a button
// that shows its label and the current choice and opens a menu of the others, and a toggle button.
// They hold no state of their own beyond what the caller binds; every label and choice comes from
// app-core.

import SwiftUI

/// A search-styled text field with a magnifier and, on macOS, the `/` key hint. The caller owns the
/// text and the focus, and reacts to the text changing.
struct FilterField: View {
    let placeholder: String
    let label: String
    @Binding var text: String
    var focused: FocusState<Bool>.Binding
    /// Escape with the field already empty (the caller's chance to clear what sits behind it).
    var onEscape: () -> Void = {}

    var body: some View {
        OTHStack(spacing: .sm) {
            Image(systemName: "magnifyingglass").foregroundStyle(Tokens.Colors.textMuted)
            TextField(placeholder, text: $text)
                .textFieldStyle(.plain)
                .otFont(.body)
                .focused(focused)
                .onSubmit { focused.wrappedValue = false }
                .onKeyPress(.escape) {
                    guard focused.wrappedValue else { return .ignored }
                    if text.isEmpty { focused.wrappedValue = false } else { text = ""; onEscape() }
                    return .handled
                }
                .accessibilityLabel(label)
                #if os(iOS)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                #endif
            #if os(macOS)
            Text("/")
                .otFont(.caption, design: .monospaced)
                .foregroundStyle(Tokens.Colors.textMuted)
                .accessibilityHidden(true)
            #endif
        }
        .otPadding(.vertical, .xs)
        .otPadding(.horizontal, .sm)
        .otFieldSurface(focused: focused.wrappedValue)
        .frame(minWidth: OTScale()(.list) / 2)
    }
}

/// A menu button that reads "Label Current" (the label muted) and lists its choices.
struct LabeledMenu<Content: View>: View {
    let label: String
    let current: String
    @ViewBuilder let content: Content

    var body: some View {
        Menu { content } label: {
            Text("\(label) ").foregroundStyle(Tokens.Colors.textMuted) + Text(current)
        }
        .fixedSize()
    }
}

/// A radio menu over app-core's options: each has a label, and the chosen one carries the check.
struct RadioMenu<Value: Hashable>: View {
    struct Option {
        let value: Value
        let label: String
        let selected: Bool
    }

    let label: String
    let options: [Option]
    let pick: (Value) -> Void

    var body: some View {
        LabeledMenu(label: label, current: options.first(where: \.selected)?.label ?? "") {
            Picker(label, selection: Binding(
                get: { options.first(where: \.selected)?.value },
                set: { if let value = $0 { pick(value) } }
            )) {
                ForEach(options, id: \.label) { Text($0.label).tag(Optional($0.value)) }
            }
            .pickerStyle(.inline)
        }
    }
}

/// A toolbar button with an on state (a "Messages" search switch): the pressed look, and the
/// selected trait for VoiceOver.
struct ToolbarToggle: View {
    let title: String
    let isOn: Bool
    let help: String
    let toggle: () -> Void

    var body: some View {
        Button(action: toggle) {
            Text(title)
                .otPadding(.vertical, .xxs)
                .otPadding(.horizontal, .xs)
                .background(
                    isOn ? OTTheme.toneActive.opacity(Tokens.Opacity.selection) : .clear,
                    in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
                )
        }
        .help(help)
        .accessibilityAddTraits(isOn ? .isSelected : [])
    }
}
