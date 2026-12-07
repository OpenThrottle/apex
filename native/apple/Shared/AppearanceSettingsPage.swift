// Settings › Appearance, drawn from app-core's `appearancePageView` (the same page the Dioxus app
// shows): a live preview, colour scheme, palette swatches, accent, UI and code fonts and, on the Mac,
// the text size. Every control sends its choice to the `AppearanceStore`; nothing here decides.

import SwiftUI

struct AppearanceSettingsPage: View {
    @Environment(AppearanceStore.self) private var store
    @Environment(\.colorScheme) private var colorScheme
    /// The Mac's text size (⌘+ / ⌘−), as the app root stores it. iOS follows Dynamic Type instead.
    @AppStorage("textScalePercent") private var textScalePercent = 100
    private let scale = OTScale()

    private var textScale: TextScale { textScaleFromPercent(percent: Int64(textScalePercent)) }
    private var page: AppearancePageView {
        appearancePageView(prefs: store.prefs, textScale: textScale)
    }

    var body: some View {
        let page = page
        // The settings page's own column (SettingsScreen): the preview, two cards of rows, then the
        // terminal's, as the Dioxus page lays them out.
        OTVStack(alignment: .leading, spacing: .md) {
            preview
            SettingsCard {
                SettingsPlainRow { schemeRow(page) }
                SettingsPlainRow { paletteRow(page) }
                SettingsPlainRow { accentRow(page) }
            }
            SettingsCard {
                SettingsPlainRow { FontRow(row: page.uiFont) { store.setUiFont($0.fontChoice) } }
                SettingsPlainRow { FontRow(row: page.monoFont) { store.setMonoFont($0.fontChoice) } }
                #if os(macOS)
                SettingsPlainRow { textSizeRow(page) }
                #endif
            }
            TerminalAppearanceSection()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: Preview

    /// A few lines drawn in the live tokens, so a change shows here as it is made. It sits on a
    /// raised surface, like the Dioxus page's, so the palette's card colour shows too.
    private var preview: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Text("Preview").otFont(.headline).foregroundStyle(Tokens.Colors.text)
            Text("The quick brown fox jumps over the lazy dog.")
                .otFont(.body).foregroundStyle(Tokens.Colors.text)
            Text("cargo xtask ci --fast")
                .otFont(.mono)
                .foregroundStyle(Tokens.Colors.text)
                .otPadding(.horizontal, .sm)
                .otPadding(.vertical, .xs)
                .background(Tokens.Colors.codeBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            OTHStack(spacing: .sm) {
                previewPill("Active", tone: OTTheme.toneActive)
                previewPill("Passed", tone: Tokens.Colors.toneSuccess)
            }
        }
        .otPadding(.lg)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(
            RoundedRectangle(cornerRadius: Tokens.Radius.md)
                .strokeBorder(Tokens.Colors.border, lineWidth: 1)
        )
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Preview of the chosen appearance")
    }

    private func previewPill(_ text: String, tone: Color) -> some View {
        Text(text)
            .otFont(.caption, weight: .medium)
            .foregroundStyle(tone)
            .otPadding(.horizontal, .sm)
            .otPadding(.vertical, .xxs)
            .background(tone.opacity(0.15), in: Capsule())
    }

    // MARK: Scheme

    private func schemeRow(_ page: AppearancePageView) -> some View {
        row(label: page.schemeLabel, help: page.schemeHelp) {
            Picker(page.schemeLabel, selection: Binding(
                get: { page.scheme.first(where: \.selected)?.scheme ?? .system },
                set: { store.setScheme($0) }
            )) {
                ForEach(page.scheme, id: \.label) { choice in
                    Text(choice.label).tag(choice.scheme)
                }
            }
            .labelsHidden()
            .pickerStyle(.segmented)
            .fixedSize()
        }
    }

    // MARK: Palette

    private func paletteRow(_ page: AppearancePageView) -> some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            labels(page.paletteLabel, page.paletteHelp)
            LazyVGrid(
                columns: [GridItem(.adaptive(minimum: scale(136)), spacing: scale(.sm))],
                alignment: .leading, spacing: scale(.sm)
            ) {
                ForEach(page.palettes, id: \.id) { swatch in
                    SwatchButton(
                        label: swatch.label, selected: swatch.selected,
                        colors: colorScheme == .dark ? swatch.dark : swatch.light
                    ) {
                        store.setPalette(swatch.id)
                    }
                }
            }
        }
        .accessibilityElement(children: .contain)
    }

    // MARK: Accent

    private func accentRow(_ page: AppearancePageView) -> some View {
        let fallback = colorScheme == .dark ? page.accentDefaultDark : page.accentDefaultLight
        return row(label: page.accentLabel, help: page.accentHelp) {
            OTHStack(spacing: .sm) {
                ColorPicker(page.accentLabel, selection: Binding(
                    get: { Color(hex: page.accent ?? fallback) ?? Tokens.Colors.toneActive },
                    set: { store.setAccent($0.hexString) }
                ), supportsOpacity: false)
                .labelsHidden()
                .accessibilityLabel(page.accentLabel)
                .accessibilityHint(page.accentHelp)
                if page.canResetAccent {
                    Button("Reset") { store.setAccent(nil) }
                        .buttonStyle(.borderless)
                }
            }
        }
    }

    // MARK: Text size

    #if os(macOS)
    private func textSizeRow(_ page: AppearancePageView) -> some View {
        row(label: page.textSizeLabel, help: page.textSizeHelp) {
            OTHStack(spacing: .sm) {
                Button { textScalePercent = Int(textScaleDecreased(scale: textScale).percent) } label: {
                    Text("\u{2212}")
                }
                .disabled(!page.canDecreaseText)
                .accessibilityLabel("Decrease text size")
                Text("\(page.textSizePercent)%")
                    .otFont(.body)
                    .monospacedDigit()
                    .foregroundStyle(Tokens.Colors.text)
                    .frame(minWidth: scale(48))
                Button { textScalePercent = Int(textScaleIncreased(scale: textScale).percent) } label: {
                    Text("+")
                }
                .disabled(!page.canIncreaseText)
                .accessibilityLabel("Increase text size")
                if !page.textSizeIsDefault {
                    Button("Reset") { textScalePercent = Int(textScaleDefault().percent) }
                        .buttonStyle(.borderless)
                }
            }
        }
    }
    #endif

    // MARK: Pieces

    private func labels(_ label: String, _ help: String) -> some View {
        SettingsLabels(label: label, help: help)
    }

    private func row<Control: View>(
        label: String, help: String, @ViewBuilder control: () -> Control
    ) -> some View {
        SettingsLabelledRow(label: label, help: help, control: control)
    }
}

/// A row's label over its muted help, read as one element.
struct SettingsLabels: View {
    let label: String
    let help: String

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(label).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
            Text(help)
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityElement(children: .combine)
    }
}

/// The labels with the control to their right, or under them when the width runs out.
struct SettingsLabelledRow<Control: View>: View {
    let label: String
    let help: String
    @ViewBuilder var control: Control

    init(label: String, help: String, @ViewBuilder control: () -> Control) {
        self.label = label
        self.help = help
        self.control = control()
    }

    var body: some View {
        ViewThatFits(in: .horizontal) {
            OTHStack(spacing: .lg) {
                SettingsLabels(label: label, help: help)
                OTSpacer(minLength: .md)
                control
            }
            OTVStack(alignment: .leading, spacing: .sm) {
                SettingsLabels(label: label, help: help)
                control
            }
        }
    }
}

/// One palette or terminal theme as a button: a strip of its colours (the half that matches the
/// scheme in force; the first is the strip's background, the rest its dots), then its name. The
/// chosen one is outlined in the active tone.
struct SwatchButton: View {
    let label: String
    let selected: Bool
    /// `#RRGGBB`, the scheme's half.
    let colors: [String]
    let choose: () -> Void
    private let scale = OTScale()

    private var swatchColors: [Color] { colors.map { Color(hex: $0) ?? .clear } }

    var body: some View {
        Button(action: choose) {
            OTVStack(alignment: .leading, spacing: .xs) {
                strip
                Text(label)
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.text)
                    .lineLimit(1)
            }
            .otPadding(.sm)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Tokens.Colors.surfaceRaised, in: shape)
            .overlay(
                shape.strokeBorder(
                    selected ? OTTheme.toneActive : Tokens.Colors.border,
                    lineWidth: selected ? 2 : 1
                )
            )
            .contentShape(shape)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
        .accessibilityAddTraits(selected ? [.isSelected] : [])
    }

    private var shape: RoundedRectangle { RoundedRectangle(cornerRadius: Tokens.Radius.sm) }

    /// The surface with its text, raised surface, text, active and success colours as dots.
    private var strip: some View {
        let colors = swatchColors
        return OTHStack(spacing: .xs) {
            ForEach(Array(colors.dropFirst().enumerated()), id: \.offset) { _, color in
                Circle().fill(color).aspectRatio(1, contentMode: .fit).frame(maxWidth: scale(36))
            }
        }
        .otPadding(.sm)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(colors.first ?? .clear, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
        .overlay(
            RoundedRectangle(cornerRadius: Tokens.Radius.sm)
                .strokeBorder(Tokens.Colors.border, lineWidth: 1)
        )
        .accessibilityHidden(true)
    }
}

/// What a font row picked: a preset by its stored id, or a custom family. The Appearance page reads
/// it as a `FontChoice`, the Terminal page as a `TerminalFont`.
enum FontPick {
    case preset(String)
    case custom(String)

    var fontChoice: FontChoice {
        switch self {
        case .preset(let id): fontChoiceFromStored(stored: id)
        case .custom(let name): fontChoiceCustom(name: name)
        }
    }

    var terminalFont: TerminalFont {
        switch self {
        case .preset(let id): terminalFontFromStored(stored: id)
        case .custom(let name): terminalFontCustom(name: name)
        }
    }
}

/// A font row: a menu of the presets and Custom and, once Custom is chosen, a box for the family
/// name that commits on submit or when focus leaves.
struct FontRow: View {
    let row: FontRowView
    let choose: (FontPick) -> Void
    @State private var customOpen = false
    @State private var draft = ""
    @FocusState private var focused: Bool
    private let scale = OTScale()

    private var customSelected: Bool { row.choices.contains { $0.selected && $0.custom } }
    private var open: Bool { customOpen || customSelected }
    private var shown: String {
        open ? "custom" : row.choices.first(where: \.selected)?.id ?? ""
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            ViewThatFits(in: .horizontal) {
                OTHStack(spacing: .lg) {
                    labels
                    OTSpacer(minLength: .md)
                    picker
                }
                OTVStack(alignment: .leading, spacing: .sm) {
                    labels
                    picker
                }
            }
            if open {
                OTVStack(alignment: .leading, spacing: .xs) {
                    TextField(row.label, text: $draft, prompt: Text(row.customPlaceholder))
                        .labelsHidden()
                        .otField()
                        .focused($focused)
                        .onSubmit(commit)
                        .onChange(of: focused) { _, isFocused in
                            if !isFocused { commit() }
                        }
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        #endif
                        .autocorrectionDisabled()
                        .accessibilityLabel(row.label)
                        .accessibilityHint(row.customHelp)
                    Text(row.customHelp)
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .onAppear { draft = row.customName }
        .onChange(of: row.customName) { _, name in
            if !focused { draft = name }
        }
    }

    private var labels: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(row.label).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
            Text(row.help)
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityElement(children: .combine)
    }

    private var picker: some View {
        Picker(row.label, selection: Binding(
            get: { shown },
            set: { id in
                if id == "custom" {
                    customOpen = true
                } else {
                    customOpen = false
                    choose(.preset(id))
                }
            }
        )) {
            ForEach(row.choices, id: \.id) { choice in
                Text(choice.label).tag(choice.id)
            }
        }
        .labelsHidden()
        .pickerStyle(.menu)
        .fixedSize()
        .accessibilityLabel(row.label)
        .accessibilityHint(row.help)
    }

    private func commit() {
        choose(.custom(draft))
    }
}
