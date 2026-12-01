// Dictation for a text field, driven entirely by app-core's `DictationView`: a mic button that
// starts and stops a session, and, while one runs, a strip with the live transcript and a cancel
// button. Where there is no engine (below macOS 26 / iOS 26) both stay hidden. On the Mac,
// Shift+Command+M toggles dictation: press to talk, press again to finish (Escape is already the
// chat's Stop, so cancelling is the strip's button).

import SwiftUI

/// The mic button for a field's toolbar.
struct DictationButton: View {
    let dictation: DictationView
    let send: (Intent) -> Void

    var body: some View {
        if dictation.available {
            let listening = dictation.phase != .idle
            Button { send(.toggleDictation) } label: {
                Label(
                    listening ? "Finish dictation" : "Dictate",
                    systemImage: listening ? "mic.fill" : "mic"
                )
                .labelStyle(.iconOnly)
                .otFont(.body)
                .foregroundStyle(listening ? Tokens.Colors.toneDanger : Tokens.Colors.text)
                .symbolEffect(.pulse, isActive: dictation.phase == .listening)
            }
            .buttonStyle(.plain)
            .disabled(listening ? !dictation.canStop : !dictation.canStart)
            .help(help)
            .accessibilityLabel(listening ? "Finish dictation" : "Dictate")
            #if os(macOS)
            .keyboardShortcut("m", modifiers: [.command, .shift])
            #endif
        }
    }

    private var help: String {
        switch dictation.phase {
        case .idle: dictation.startDisabledReason ?? "Dictate (⇧⌘M)"
        case .listening: "Finish dictation (⇧⌘M)"
        case .stopping: "Finishing…"
        }
    }
}

/// While a session runs: what has been heard so far, and a way to throw it away. After a failure:
/// why. Nothing otherwise.
struct DictationStrip: View {
    let dictation: DictationView
    let send: (Intent) -> Void

    var body: some View {
        if dictation.phase != .idle {
            OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
                Image(systemName: "waveform")
                    .foregroundStyle(Tokens.Colors.toneDanger)
                    .symbolEffect(.variableColor.iterative, isActive: dictation.phase == .listening)
                Text(transcript)
                    .otFont(.body)
                    .foregroundStyle(dictation.partial.isEmpty ? Tokens.Colors.textMuted : Tokens.Colors.text)
                    .lineLimit(3)
                    .truncationMode(.head)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .animation(.default, value: dictation.partial)
                Button { send(.cancelDictation) } label: {
                    Label("Discard dictation", systemImage: "xmark.circle.fill")
                        .labelStyle(.iconOnly)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
                .buttonStyle(.plain)
                .disabled(!dictation.canCancel)
                .help("Discard what was dictated")
            }
            .otPadding(.horizontal, .md)
            .otPadding(.vertical, .sm)
            .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Dictating")
        } else if let error = dictation.error {
            Label(error, systemImage: "mic.slash")
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.toneDanger)
        }
    }

    private var transcript: String {
        if !dictation.partial.isEmpty { return dictation.partial }
        return dictation.phase == .stopping ? "Finishing…" : "Listening…"
    }
}
