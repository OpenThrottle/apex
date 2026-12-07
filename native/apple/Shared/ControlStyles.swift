import SwiftUI

/// The app's checkbox: an 18-point box (scaled with text) in a padded row. The whole row toggles
/// and washes on hover. The Dioxus `Checkbox` draws the same thing.
struct OTCheckboxToggleStyle: ToggleStyle {
    func makeBody(configuration: Configuration) -> some View {
        OTCheckboxRow(configuration: configuration)
    }
}

private struct OTCheckboxRow: View {
    let configuration: ToggleStyleConfiguration
    @State private var hovering = false
    @Environment(\.isEnabled) private var enabled
    private let scale = OTScale()

    var body: some View {
        Button { configuration.isOn.toggle() } label: {
            OTHStack(spacing: .sm) {
                box
                configuration.label.otFont(.body).foregroundStyle(Tokens.Colors.text)
                Spacer(minLength: 0)
            }
            .otPadding(.sm)
            .background(
                hovering && enabled ? Tokens.Colors.border.opacity(Tokens.Opacity.wash) : .clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .accessibilityAddTraits(.isToggle)
        .accessibilityValue(configuration.isOn ? "checked" : "unchecked")
    }

    private var box: some View {
        RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            .fill(configuration.isOn ? OTTheme.toneActive : Color.clear)
            .overlay {
                RoundedRectangle(cornerRadius: Tokens.Radius.sm)
                    .strokeBorder(configuration.isOn ? OTTheme.toneActive : Tokens.Colors.border, lineWidth: 1)
            }
            .overlay {
                if configuration.isOn {
                    Image(systemName: "checkmark")
                        .font(.system(size: scale(11), weight: .bold))
                        .foregroundStyle(.white)
                }
            }
            .frame(width: scale(18), height: scale(18))
    }
}

/// The app's dropdown: a bordered, full-width control with a body-size label and a chevron inset
/// from the right edge by the padding the text has on the left. The choices are the menu's content,
/// usually an inline `Picker`.
struct OTDropdown<Choices: View>: View {
    let current: String
    @ViewBuilder let choices: () -> Choices
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        Menu {
            choices()
        } label: {
            OTHStack(spacing: .sm) {
                Text(current).otFont(.body).foregroundStyle(Tokens.Colors.text).lineLimit(1)
                Spacer(minLength: 0)
                Image(systemName: "chevron.down")
                    .otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
            }
            .otPadding(.horizontal, .sm)
            .otPadding(.vertical, .xs)
            .frame(maxWidth: .infinity)
            .overlay {
                RoundedRectangle(cornerRadius: Tokens.Radius.sm).strokeBorder(Tokens.Colors.border)
            }
            .contentShape(Rectangle())
            .opacity(enabled ? 1 : Tokens.Opacity.disabled)
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
    }
}

/// A choice inside an `OTDropdown`: pick one of `options` by id.
struct OTChoice: Identifiable {
    let id: String
    let label: String
    var enabled = true
    /// A tooltip for the option: why a disabled one cannot be picked.
    var help: String?
}

extension OTDropdown where Choices == AnyView {
    init(selection: Binding<String>, options: [OTChoice], placeholder: String = "Automatic") {
        self.current = options.first(where: { $0.id == selection.wrappedValue })?.label ?? placeholder
        self.choices = {
            AnyView(
                Picker("", selection: selection) {
                    ForEach(options) { option in
                        Text(option.label).tag(option.id).disabled(!option.enabled)
                            .help(option.help ?? "")
                    }
                }
                .pickerStyle(.inline)
                .labelsHidden()
            )
        }
    }
}
