// Controls shared by the projects, repositories and plan screens.

import SwiftUI

/// A button that is disabled by the model, with the model's reason under it.
struct ReasonButton: View {
    let title: String
    let enabled: Bool
    let reason: String?
    var prominent = false
    let action: () -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            if prominent {
                Button(title, action: action)
                    .buttonStyle(.borderedProminent)
                    .tint(OTTheme.toneActive)
                    .disabled(!enabled)
            } else {
                Button(title, action: action)
                    .buttonStyle(.bordered)
                    .disabled(!enabled)
            }
            if !enabled { Reason(text: reason) }
        }
    }
}

/// A destructive button that asks first, disabled with the model's reason when it cannot run.
struct ConfirmButton: View {
    let title: String
    let prompt: String
    let confirmLabel: String
    let enabled: Bool
    let reason: String?
    let onConfirm: () -> Void
    @State private var asking = false

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Button(title, role: .destructive) { asking = true }
                .buttonStyle(.bordered)
                .disabled(!enabled)
            if !enabled { Reason(text: reason) }
        }
        .confirmationDialog(title, isPresented: $asking, titleVisibility: .visible) {
            Button(confirmLabel, role: .destructive, action: onConfirm)
        } message: {
            Text(prompt)
        }
    }
}

/// A row that opens something: leading content, a title and subtitles, and a chevron.
struct NavRow<Leading: View>: View {
    let title: String
    var subtitles: [String] = []
    var tag: String?
    /// A second, warning-toned label beside the tag (a repository whose checkout is missing).
    var warning: String?
    @ViewBuilder var leading: Leading

    var body: some View {
        OTHStack(spacing: .md) {
            leading
            OTVStack(alignment: .leading, spacing: .xxs) {
                OTHStack(spacing: .sm) {
                    Text(title).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                    if let tag { SoftPill(text: tag, tone: .neutral) }
                    if let warning { SoftPill(text: warning, tone: .warning) }
                }
                ForEach(subtitles, id: \.self) { line in
                    Text(line).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(2).multilineTextAlignment(.leading)
                }
            }
            OTSpacer(minLength: .sm)
            Image(systemName: "chevron.right")
                .otFont(.caption, weight: .semibold)
                .foregroundStyle(Tokens.Colors.textMuted)
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }
}

/// A caption in error colour.
struct FieldError: View {
    let text: String?

    var body: some View {
        if let text { Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger) }
    }
}

/// A random seed for the model's shuffles and new-project colours.
func newSeed() -> UInt64 { UInt64.random(in: UInt64.min...UInt64.max) }
