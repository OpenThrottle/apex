// How a disabled control says why (OT plan a2a61f62): a tooltip on the Mac, where the pointer hovers,
// and a footnote under the control on iOS, where nothing hovers. The reason is the model's text.

import SwiftUI

extension View {
    /// The Mac's tooltip for a disabled control: the model's reason while it is disabled, nothing
    /// otherwise. Applied outside `.disabled`, so the tooltip still shows.
    func otDisabledHelp(enabled: Bool, reason: String?) -> some View {
        help(enabled ? "" : reason ?? "")
    }
}

/// The reasons of a row of disabled buttons, as footnotes: shown on iOS only (the Mac shows them as
/// tooltips) and each text once.
struct TouchReasons: View {
    let reasons: [String?]

    var body: some View {
        #if os(iOS)
        OTVStack(alignment: .leading, spacing: .xxs) {
            ForEach(Array(unique.enumerated()), id: \.offset) { _, text in
                Text(text)
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        #else
        EmptyView()
        #endif
    }

    private var unique: [String] {
        var seen = Set<String>()
        return reasons.compactMap { $0 }.filter { seen.insert($0).inserted }
    }
}

/// A diff or count in the added or removed colour.
struct DiffCount: View {
    let value: UInt32
    let added: Bool

    var body: some View {
        Text("\(added ? "+" : "\u{2212}")\(value)")
            .otFont(.caption, weight: .medium, design: .monospaced)
            .foregroundStyle(added ? Tokens.Colors.toneSuccess : Tokens.Colors.toneDanger)
            .accessibilityLabel("\(value) \(added ? "added" : "removed")")
    }
}
