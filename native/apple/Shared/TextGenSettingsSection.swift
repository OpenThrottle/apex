// Settings → Agents → Background text (plan 01a23a7f): which generator writes chat titles, branch
// names and commit and pull request text, its API key, a test, and the recent generations. It
// decides nothing: app-core's `TextGenSettingsView` carries every word, which fields show and what is
// enabled, and each control sends a `TextGenInput`. A saved key is never shown, only whether one is.

import SwiftUI

struct TextGenSettingsSection: View {
    let view: TextGenSettingsView
    let send: (Intent) -> Void

    private func input(_ input: TextGenInput) { send(.textGen(input: input)) }

    private var editable: Bool { view.disabledReason == nil && !view.busy }

    var body: some View {
        SettingsFormSection(view.title) {
            OTVStack(alignment: .leading, spacing: .xs) {
                SoftPill(text: view.status, tone: view.tone)
                Text(view.explanation)
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if view.loaded {
                controls
            } else if let error = view.error {
                Banner(text: error, tone: .danger)
            } else {
                ProgressView().controlSize(.small)
            }
            recent
        }
    }

    @ViewBuilder private var controls: some View {
        Picker("Generator", selection: choice(view.modes) { .setMode(mode: $0) }) {
            ForEach(view.modes, id: \.id) { mode in Text(mode.label).tag(mode.id) }
        }
        .labelsHidden()
        .pickerStyle(.segmented)
        .fixedSize()
        .disabled(!editable)

        if view.showDriver {
            ChoiceRow(label: "Agent", choices: view.drivers, enabled: editable) {
                input(.setDriver(driver: $0))
            }
        }
        if view.showProvider {
            ChoiceRow(label: "Provider", choices: view.providers, enabled: editable) {
                input(.setProvider(provider: $0))
            }
            TextGenField(label: "Base URL") {
                TextField(view.baseUrlPlaceholder, text: text(view.baseUrl) { .setBaseUrl(text: $0) })
                    .disabled(!editable)
            }
        }
        if view.showModel {
            TextGenField(label: "Model") {
                TextField(view.modelPlaceholder, text: text(view.model) { .setModel(text: $0) })
                    .disabled(!editable)
            }
        }
        if view.showProvider { keyRow }

        if let error = view.error { Banner(text: error, tone: .danger) }

        OTHStack(spacing: .sm) {
            Button(view.busy ? "Saving…" : "Save") { input(.save) }
                .keyboardShortcut(.defaultAction)
                .disabled(!view.canSave)
            if view.dirty {
                Button("Revert") { input(.revert) }.disabled(view.busy)
            }
            Button(view.testing ? "Testing…" : "Test") { input(.test) }
                .disabled(!view.canTest)
            if view.busy || view.testing { ProgressView().controlSize(.small) }
            Spacer(minLength: 0)
        }
        .help(view.disabledReason ?? "")

        if let test = view.test {
            Banner(
                text: test.detail.isEmpty ? test.text : "\(test.text) (\(test.detail))",
                tone: test.ok ? .success : .danger
            )
        }
    }

    private var keyRow: some View {
        TextGenField(label: "API key") {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    SecureField("Paste a key", text: text(view.key) { .setKey(text: $0) })
                        .disabled(!editable)
                    Button("Save key") { input(.saveKey) }.disabled(!view.canSaveKey)
                    Button("Delete key", role: .destructive) { input(.clearKey) }
                        .disabled(!view.canClearKey)
                }
                Text(view.keyStatus).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }

    @ViewBuilder private var recent: some View {
        Text(view.recentTitle).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
        if view.recent.isEmpty {
            Text(view.recentEmpty).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
        }
        ForEach(Array(view.recent.enumerated()), id: \.offset) { _, row in RecentRow(row: row) }
    }

    /// A binding over a list of choices: reads the selected id, sends the picked one.
    private func choice(
        _ choices: [TextGenChoiceView], _ make: @escaping (String) -> TextGenInput
    ) -> Binding<String> {
        Binding(get: { choices.first(where: \.selected)?.id ?? "" }, set: { input(make($0)) })
    }

    /// A binding over a field app-core owns: every keystroke goes back as an input.
    private func text(_ value: String, _ make: @escaping (String) -> TextGenInput) -> Binding<String> {
        Binding(get: { value }, set: { input(make($0)) })
    }
}

/// A labelled field on its own line.
private struct TextGenField<Content: View>: View {
    let label: String
    @ViewBuilder var content: Content

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(label).otFont(.caption, weight: .medium).foregroundStyle(Tokens.Colors.textMuted)
            content.textFieldStyle(.roundedBorder)
        }
    }
}

/// A menu over app-core's choices; with none selected it reads "Choose…".
private struct ChoiceRow: View {
    let label: String
    let choices: [TextGenChoiceView]
    let enabled: Bool
    let pick: (String) -> Void

    var body: some View {
        TextGenField(label: label) {
            Picker(label, selection: Binding(
                get: { choices.first(where: \.selected)?.id ?? "" },
                set: { if !$0.isEmpty { pick($0) } }
            )) {
                if !choices.contains(where: \.selected) { Text("Choose…").tag("") }
                ForEach(choices, id: \.id) { choice in Text(choice.label).tag(choice.id) }
            }
            .labelsHidden()
            .pickerStyle(.menu)
            .fixedSize()
            .disabled(!enabled)
        }
    }
}

/// One recent generation: what it was for, who wrote it, how long it took, and the text.
private struct RecentRow: View {
    let row: TextGenRowView

    private var meta: String {
        let at = Date(timeIntervalSince1970: TimeInterval(row.atMs) / 1000)
            .formatted(Date.FormatStyle(date: .abbreviated, time: .shortened))
        return "\(row.generator) · \(row.elapsed) · \(at)"
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                SoftPill(text: row.kindLabel, tone: row.ok ? .neutral : .danger)
                Text(meta).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                Spacer(minLength: 0)
            }
            Text(row.text)
                .otFont(.caption, design: .monospaced)
                .foregroundStyle(row.ok ? Tokens.Colors.text : Tokens.Colors.toneDanger)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
