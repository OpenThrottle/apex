// The terminal's settings (plan 01a2445b), drawn where the Dioxus app draws them from the same views:
// the shell rows, which are the daemon's settings (`TerminalSettingsView`, each control sends a
// `TerminalSettingsInput`), as a section of Settings › General; and the terminal's font, size and
// theme, which are this device's appearance (`appearanceTerminalPage`, each control goes through the
// `AppearanceStore`), as a section of Settings › Appearance. Nothing here decides: every word,
// draft, enabled state and refusal comes from app-core.

import SwiftUI

/// Settings › General › Terminal: the shell the integrated terminal runs and its arguments, as a
/// section of the General page's grouped form.
struct TerminalShellSection: View {
    let view: TerminalSettingsView
    let send: (Intent) -> Void

    private func input(_ input: TerminalSettingsInput) { send(.terminalSettings(input: input)) }

    var body: some View {
        SettingsFormSection(view.title) {
            if let error = view.loadError { Banner(text: error, tone: .danger) }
            TerminalShellRow(
                row: view.shell, enabled: view.canChange, disabledReason: view.changeDisabledReason,
                onInput: { input(.setShell(text: $0)) }, onSave: { input(.saveShell) },
                onReset: { input(.useLoginShell) })
            TerminalShellRow(
                row: view.args, enabled: view.canChange, disabledReason: view.changeDisabledReason,
                onInput: { input(.setArgs(text: $0)) }, onSave: { input(.saveArgs) },
                onReset: { input(.useDefaultArgs) })
            Text(view.explanation)
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// Settings › Appearance › Terminal: the terminal's font, size and theme, a heading and a card
/// under the page's own cards.
struct TerminalAppearanceSection: View {
    @Environment(AppearanceStore.self) private var store
    @Environment(\.colorScheme) private var colorScheme
    private let scale = OTScale()

    var body: some View {
        let page = appearanceTerminalPage(prefs: store.prefs)
        OTVStack(alignment: .leading, spacing: .md) {
            SettingsSectionHeading(page.title)
            SettingsCard {
                SettingsPlainRow { FontRow(row: page.font) { store.setTerminalFont($0.terminalFont) } }
                SettingsPlainRow { sizeRow(page) }
                SettingsPlainRow { themeRow(page) }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func sizeRow(_ page: TerminalAppearancePageView) -> some View {
        let size = Int64(page.fontSize)
        return SettingsLabelledRow(label: page.sizeLabel, help: page.sizeHelp) {
            OTHStack(spacing: .sm) {
                Button { store.setTerminalFontSize(size - 1) } label: { Text("\u{2212}") }
                    .disabled(!page.canDecreaseSize)
                    .accessibilityLabel("Smaller terminal text")
                Text("\(page.fontSize) pt")
                    .otFont(.body)
                    .monospacedDigit()
                    .foregroundStyle(Tokens.Colors.text)
                    .frame(minWidth: scale(48))
                Button { store.setTerminalFontSize(size + 1) } label: { Text("+") }
                    .disabled(!page.canIncreaseSize)
                    .accessibilityLabel("Larger terminal text")
                if !page.sizeIsDefault {
                    Button("Reset") { store.setTerminalFontSize(Int64(page.defaultFontSize)) }
                        .buttonStyle(.borderless)
                }
            }
        }
    }

    private func themeRow(_ page: TerminalAppearancePageView) -> some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            SettingsLabels(label: page.themeLabel, help: page.themeHelp)
            LazyVGrid(
                columns: [GridItem(.adaptive(minimum: scale(136)), spacing: scale(.sm))],
                alignment: .leading, spacing: scale(.sm)
            ) {
                ForEach(page.themes, id: \.id) { theme in
                    SwatchButton(
                        label: theme.label, selected: theme.selected,
                        colors: colorScheme == .dark ? theme.dark : theme.light
                    ) {
                        store.setTerminalTheme(theme.id)
                    }
                }
            }
        }
        .accessibilityElement(children: .contain)
    }
}

/// A shell setting: its labels, what is in force with a reset to the default, the daemon's refusal,
/// and a box edited as a draft that "Save" (or Return) sends.
private struct TerminalShellRow: View {
    let row: TerminalShellRowView
    let enabled: Bool
    let disabledReason: String?
    let onInput: (String) -> Void
    let onSave: () -> Void
    let onReset: () -> Void
    private let scale = OTScale()

    var body: some View {
        // A row of the General page's grouped form, which draws its own separators and padding.
        ViewThatFits(in: .horizontal) {
            OTHStack(alignment: .center, spacing: .lg) {
                labels
                OTSpacer(minLength: .md)
                control.frame(width: scale(320))
            }
            OTVStack(alignment: .leading, spacing: .sm) {
                labels
                control
            }
        }
        .opacity(enabled ? 1 : 0.55)
        .help(disabledReason ?? "")
    }

    private var labels: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            SettingsLabels(label: row.label, help: row.help)
            OTHStack(spacing: .sm) {
                Text(row.current)
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                if row.canReset {
                    Button(row.resetLabel, action: onReset)
                        .buttonStyle(.borderless)
                        .otFont(.caption)
                        .foregroundStyle(Tone.active.color)
                        .disabled(!enabled || row.busy)
                }
            }
            if let error = row.error {
                Text(error)
                    .otFont(.caption)
                    .foregroundStyle(Tone.danger.color)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(.isStaticText)
            }
        }
    }

    private var control: some View {
        OTHStack(spacing: .sm) {
            TextField(row.label, text: Binding(get: { row.draft }, set: onInput), prompt: Text(row.placeholder))
                .labelsHidden()
                .otField()
                .otFont(.mono)
                .autocorrectionDisabled()
                #if os(iOS)
                .textInputAutocapitalization(.never)
                #endif
                .onSubmit { if row.canSave { onSave() } }
                .disabled(!enabled || row.busy)
                .accessibilityLabel(row.label)
                .accessibilityHint(row.error ?? row.help)
            Button(row.busy ? "Saving…" : "Save", action: onSave)
                .disabled(!row.canSave)
        }
    }
}
