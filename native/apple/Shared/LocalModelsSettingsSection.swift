// Settings → Agents → Local models (plan 22da6d99): the OpenAI-compatible endpoint the `local` agent
// runs open models on (Ollama, LM Studio or custom), its optional API key, and a connection test.
// It decides nothing: app-core's `LocalModelsSettingsView` carries every word, which fields show and
// what is enabled, and each control sends a `LocalModelsInput`. A saved key is never shown, only
// whether one is.

import SwiftUI

struct LocalModelsSettingsSection: View {
    let view: LocalModelsSettingsView
    let send: (Intent) -> Void

    private func input(_ input: LocalModelsInput) { send(.localModels(input: input)) }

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
        }
        .id(view.anchor)
    }

    @ViewBuilder private var controls: some View {
        Picker("Server", selection: Binding(
            get: { view.kinds.first(where: \.selected)?.id ?? "" },
            set: { input(.setKind(kind: $0)) }
        )) {
            ForEach(view.kinds, id: \.id) { kind in Text(kind.label).tag(kind.id) }
        }
        .labelsHidden()
        .pickerStyle(.segmented)
        .fixedSize()
        .disabled(!editable)

        if view.showEndpoint {
            urlRow
            keyRow
        }

        if let error = view.error { Banner(text: error, tone: .danger) }

        OTHStack(spacing: .sm) {
            Button(view.busy ? "Saving…" : "Save") { input(.save) }
                .keyboardShortcut(.defaultAction)
                .disabled(!view.canSave)
            if view.dirty {
                Button("Revert") { input(.revert) }.disabled(view.busy)
            }
            if view.showEndpoint {
                Button(view.testing ? "Testing…" : "Test connection") { input(.test) }
                    .disabled(!view.canTest)
            }
            if view.busy || view.testing { ProgressView().controlSize(.small) }
            Spacer(minLength: 0)
        }
        .help(view.disabledReason ?? "")

        if let progress = view.progress {
            Text(progress).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
        }
        if let test = view.test {
            Banner(
                text: test.detail.isEmpty ? test.text : "\(test.text) (\(test.detail))",
                tone: test.ok ? .success : .danger
            )
            if let models = test.models {
                Text(models)
                    .otFont(.caption, design: .monospaced).foregroundStyle(Tokens.Colors.textMuted)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private var urlRow: some View {
        LocalModelsField(label: "Base URL") {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    // The prompt, not the title: in a form a title is drawn as a second label.
                    TextField("Base URL", text: Binding(
                        get: { view.baseUrl }, set: { input(.setBaseUrl(text: $0)) }
                    ), prompt: Text(view.baseUrlPlaceholder))
                    .labelsHidden()
                    .disabled(!editable || !view.baseUrlEditable)
                    if view.canOverrideUrl {
                        Button("Edit URL") { input(.editUrl) }.disabled(!editable)
                    }
                    if view.canResetUrl {
                        Button("Use default") { input(.resetUrl) }.disabled(!editable)
                    }
                }
                if let error = view.urlError {
                    Text(error).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
                }
            }
        }
    }

    private var keyRow: some View {
        LocalModelsField(label: "API key (optional)") {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    SecureField("API key", text: Binding(
                        get: { view.key }, set: { input(.setKey(text: $0)) }
                    ), prompt: Text("Paste a key"))
                    .labelsHidden()
                    .disabled(!editable)
                    Button("Save key") { input(.saveKey) }.disabled(!view.canSaveKey)
                    Button("Delete key", role: .destructive) { input(.clearKey) }
                        .disabled(!view.canClearKey)
                }
                Text(view.keyStatus).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }
}

/// A labelled field on its own line.
private struct LocalModelsField<Content: View>: View {
    let label: String
    @ViewBuilder var content: Content

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(label).otFont(.caption, weight: .medium).foregroundStyle(Tokens.Colors.textMuted)
            content.textFieldStyle(.roundedBorder)
        }
    }
}
