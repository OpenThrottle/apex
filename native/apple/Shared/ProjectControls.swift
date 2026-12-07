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

/// The key strip under a Projects or Repositories list or page: each key as a cap with what it does.
/// The hints come from the model; the strip is left out on iOS.
struct KeyStrip: View {
    let hints: [(keys: String, label: String)]
    private let scale = OTScale()

    var body: some View {
        OTHStack(spacing: .lg) {
            ForEach(Array(hints.enumerated()), id: \.offset) { _, hint in
                OTHStack(spacing: .xs) {
                    ForEach(Array(hint.keys.split(separator: " ").enumerated()), id: \.offset) { _, key in
                        // A "/" between two keys ("J / K") is the word between them, not a key.
                        if key == "/" { Text("/") } else { Keycap(text: String(key)) }
                    }
                    Text(hint.label)
                }
            }
            OTSpacer(minLength: .sm)
        }
        .otFont(.caption)
        .foregroundStyle(Tokens.Colors.textMuted)
        .lineLimit(1)
        .otPadding(.horizontal, .lg)
        .frame(minHeight: scale(34))
        .overlay(alignment: .top) { Rectangle().fill(Tokens.Colors.border).frame(height: 1) }
        .accessibilityElement(children: .combine)
    }
}

struct ProjectKeyStrip: View {
    let hints: [ProjectKeyHintView]

    var body: some View { KeyStrip(hints: hints.map { ($0.keys, $0.label) }) }
}

/// A page card (the Repository page's MCP servers, Actions and Skills cards): a heading row with
/// the title, a muted note and a trailing count, over its rows. A row draws its own top hairline.
struct PageCard<Content: View>: View {
    let title: String
    var note: String?
    var count: String?
    @ViewBuilder var content: Content

    var body: some View {
        SettingsCard {
            OTHStack(spacing: .md) {
                Text(title).otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                    .accessibilityAddTraits(.isHeader)
                if let note, !note.isEmpty {
                    Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                        .truncationMode(.tail)
                }
                OTSpacer(minLength: .sm)
                if let count, !count.isEmpty {
                    Text(count).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                        .fixedSize()
                }
            }
            .otPadding(.horizontal, .lg)
            .otPadding(.vertical, .md)
            content
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(title)
    }
}

/// A text-style button in the accent colour (a rail's "Rescan", "Remove", "Unlink").
struct RailLink: View {
    let title: String
    var enabled = true
    var reason: String?
    var label: String?
    let action: () -> Void

    var body: some View {
        Button(title, action: action)
            .buttonStyle(.plain)
            .otFont(.body)
            .foregroundStyle(OTTheme.toneActive)
            .opacity(enabled ? 1 : Tokens.Opacity.disabled)
            .disabled(!enabled)
            .help(enabled ? "" : reason ?? "")
            .accessibilityLabel(label ?? title)
            .accessibilityHint(enabled ? "" : reason ?? "")
    }
}

/// A rail section's heading: the title with a trailing count or control.
struct RailHead<Trailing: View>: View {
    let title: String
    @ViewBuilder var trailing: Trailing

    var body: some View {
        OTHStack(spacing: .sm) {
            Text(title).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
                .accessibilityAddTraits(.isHeader)
            OTSpacer(minLength: .sm)
            trailing
        }
    }
}

/// A raised card for the rail: surface, border and a warning border when `warn`.
struct RailCard<Content: View>: View {
    var warn = false
    @ViewBuilder var content: Content

    var body: some View {
        content
            .otPadding(.md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
            .overlay(
                RoundedRectangle(cornerRadius: Tokens.Radius.md)
                    .stroke(warn ? Tokens.Colors.toneWarning.opacity(Tokens.Opacity.outline) : Tokens.Colors.border)
            )
    }
}
