// Property rows: a titled list of label / value pairs for an inspector, drawn from app-core's
// `PropertyRowView`s. A value can be toned, muted, a time, a link, or just a key cap (a shortcut
// hint). Any detail screen can use it.

import SwiftUI

struct PropertyRows: View {
    let title: String
    let rows: [PropertyRowView]
    let send: (Intent) -> Void

    var body: some View {
        if !rows.isEmpty {
            OTVStack(alignment: .leading, spacing: .sm) {
                Text(title)
                    .otFont(.caption, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .accessibilityAddTraits(.isHeader)
                ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                    PropertyRow(row: row, send: send)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .contain)
            .accessibilityLabel(title)
        }
    }
}

struct PropertyRow: View {
    let row: PropertyRowView
    let send: (Intent) -> Void

    private var value: String { row.atMs.map(formatDate(ms:)) ?? row.value }

    private var valueColor: Color {
        if row.muted { return Tokens.Colors.textMuted }
        return row.tone == .neutral ? Tokens.Colors.text : row.tone.color
    }

    var body: some View {
        // A row that opens a picker is one button: the label, the value and the key cap.
        if let picker = row.picker {
            Button { send(picker.intent) } label: { content }
                .buttonStyle(.plain)
                .disabled(!picker.canOpen)
                .help(picker.disabledReason ?? "")
                .accessibilityHint(picker.disabledReason ?? "")
        } else {
            content
        }
    }

    private var content: some View {
        OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
            Text(row.label)
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
            OTSpacer(minLength: .sm)
            if row.picker == nil, let link = row.link {
                Button(value) { send(link) }
                    .otLinkButton()
                    .otFont(.body)
            } else if !value.isEmpty {
                Text(value)
                    .otFont(.body)
                    .foregroundStyle(valueColor)
                    .multilineTextAlignment(.trailing)
            }
            if let key = row.key {
                Keycap(text: key)
                    .accessibilityLabel("Shortcut \(key)")
            }
        }
        .contentShape(Rectangle())
    }
}

/// A shortcut hint drawn as a key cap.
struct Keycap: View {
    let text: String

    var body: some View {
        Text(text)
            .otFont(.caption, weight: .medium, design: .monospaced)
            .foregroundStyle(Tokens.Colors.textMuted)
            .otPadding(.vertical, .xxs)
            .otPadding(.horizontal, .sm)
            .background(Tokens.Colors.surface, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border))
    }
}
