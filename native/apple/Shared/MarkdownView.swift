// Markdown, drawn from the ot-markdown tree the views carry (ADR-23), never parsed here.
// The Dioxus renderer (crates/ui/src/markdown.rs) draws the same tree; keep the two in step by
// structure, not pixels. Inline runs become one AttributedString per paragraph, so text wraps and
// selects naturally; blocks stack. A link is tappable only when `markdownIsSafeLink` allows it.

import SwiftUI

struct MarkdownView: View {
    let doc: Document
    /// The resolved references the view carries; a reference not listed here stays plain text.
    var references: [ReferenceView] = []
    /// Opens a resolved reference (`.openReference`). Nil leaves every reference plain.
    var onReference: ((String) -> Void)?
    @Environment(\.otTextScale) private var textScale
    /// Dynamic Type's factor on iOS (1 on macOS), applied like `otFont` applies it.
    @ScaledMetric(relativeTo: .body) private var dynamicType: CGFloat = 1

    var body: some View {
        let refs = onReference == nil ? [:] : Dictionary(references.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        MarkdownBlocks(
            blocks: doc.blocks,
            style: MarkdownStyle(textScale: textScale * dynamicType, references: refs), depth: 0
        )
        // Selectable per message, not per block: one modifier here rather than one on every text.
        .textSelection(.enabled)
        .panExcluded()
        .environment(\.openURL, onReference == nil ? Self.safeLinks : OpenURLAction { url in
            // A reference link never reaches the system: it opens inside the app or is dropped.
            if url.scheme == referenceScheme {
                if let id = url.host(percentEncoded: false) ?? url.host { onReference?(id) }
                return .handled
            }
            return Self.openSafeLink(url)
        })
    }

    private static func openSafeLink(_ url: URL) -> OpenURLAction.Result {
        markdownIsSafeLink(url: url.absoluteString) ? .systemAction : .discarded
    }

    /// The handler when no reference can be opened (no reference link is drawn then). One shared
    /// value, so a document that redraws as it streams leaves its texts' environment unchanged: a
    /// new closure here made every selectable text under it update on every push.
    private static let safeLinks = OpenURLAction { openSafeLink($0) }
}

/// Sizes and colours for one rendering, from the generated tokens.
private struct MarkdownStyle: Equatable {
    /// The user's text size times Dynamic Type: every size below follows it.
    var textScale: CGFloat = 1
    /// Inside a quote: text is muted, like the Dioxus blockquote.
    var quoted = false
    var references: [String: ReferenceView] = [:]

    var size: CGFloat { scaled(Tokens.FontSize.body) }
    var monoSize: CGFloat { scaled(Tokens.FontSize.mono) }
    var color: Color { quoted ? Tokens.Colors.textMuted : Tokens.Colors.text }

    var inQuote: MarkdownStyle {
        var style = self
        style.quoted = true
        return style
    }
    var blockSpacing: OTSpace { .sm }

    func headingSize(_ level: UInt8) -> CGFloat {
        switch level {
        case 1: return scaled(Tokens.FontSize.title)
        case 2: return scaled(17)
        case 3: return scaled(Tokens.FontSize.headline)
        default: return size
        }
    }

    /// One step larger on touch screens, like `otFont`, then the user's text size.
    private func scaled(_ size: CGFloat) -> CGFloat {
        #if os(iOS)
        ((size + 2) * textScale).rounded()
        #else
        (size * textScale).rounded()
        #endif
    }
}

private struct MarkdownBlocks: View {
    let blocks: [Block]
    let style: MarkdownStyle
    let depth: Int

    var body: some View {
        OTVStack(alignment: .leading, spacing: style.blockSpacing) {
            // Equatable: as a reply streams only its last block changes, so only that one redraws.
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in
                MarkdownBlock(block: block, style: style, depth: depth).equatable()
            }
        }
    }
}

private struct MarkdownBlock: View, Equatable {
    let block: Block
    let style: MarkdownStyle
    let depth: Int

    var body: some View {
        switch block {
        case let .heading(level, content):
            Text(attributed(content, size: style.headingSize(level), weight: .semibold))
                .foregroundStyle(level >= 6 ? Tokens.Colors.textMuted : style.color)
                .otPadding(.top, .xs)
        case let .paragraph(content):
            paragraph(content)
        case let .list(start, tight, items):
            MarkdownList(start: start, tight: tight, items: items, style: style, depth: depth)
        case let .quote(blocks):
            MarkdownBlocks(blocks: blocks, style: style.inQuote, depth: depth + 1)
                .otPadding(.leading, .md)
                .overlay(alignment: .leading) {
                    Rectangle().fill(Tokens.Colors.quoteRule).frame(width: 3)
                }
        case let .code(_, text):
            ScrollView(.horizontal, showsIndicators: false) {
                Text(text)
                    .font(.otMono(size: style.monoSize))
                    .foregroundStyle(style.color)
                    .fixedSize()
                        .otPadding(.vertical, .sm)
                    .otPadding(.horizontal, .md)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Tokens.Colors.codeBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
        case let .table(alignments, header, rows):
            MarkdownTable(alignments: alignments, header: header, rows: rows, style: style)
        case let .collapsible(summary, children):
            // Drawn collapsed as a disclosure, like the Dioxus `<details>`.
            MarkdownCollapsible(
                summary: attributed(summary, size: style.size, weight: .semibold), children: children,
                style: style, depth: depth
            )
        case .rule:
            Rectangle().fill(Tokens.Colors.border).frame(height: 1)
        }
    }

    private func paragraph(_ content: [Inline]) -> some View {
        Text(attributed(content, size: style.size))
            .foregroundStyle(style.color)
            .fixedSize(horizontal: false, vertical: true)
    }

    private func attributed(_ content: [Inline], size: CGFloat, weight: Font.Weight = .regular) -> AttributedString {
        markdownInlines(content, style: InlineStyle(size: size, monoSize: style.monoSize, weight: weight, references: style.references))
    }
}

/// A `Collapsible` block: its summary line over its blocks, folded until opened.
private struct MarkdownCollapsible: View {
    let summary: AttributedString
    let children: [Block]
    let style: MarkdownStyle
    let depth: Int
    @State private var expanded = false

    var body: some View {
        DisclosureGroup(isExpanded: $expanded) {
            MarkdownBlocks(blocks: children, style: style, depth: depth + 1)
                .frame(maxWidth: .infinity, alignment: .leading)
                .otPadding(.top, .xs)
        } label: {
            Text(summary)
                .foregroundStyle(style.color)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

private struct MarkdownList: View {
    let start: UInt64?
    let tight: Bool
    let items: [ListItem]
    let style: MarkdownStyle
    let depth: Int

    var body: some View {
        OTVStack(alignment: .leading, spacing: tight ? .xs : style.blockSpacing) {
            ForEach(Array(items.enumerated()), id: \.offset) { index, item in
                OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
                    marker(index: index, checked: item.checked)
                    MarkdownBlocks(blocks: item.blocks, style: style, depth: depth + 1)
                }
            }
        }
        .otPadding(.leading, .xs)
    }

    @ViewBuilder
    private func marker(index: Int, checked: Bool?) -> some View {
        if let checked {
            Image(systemName: checked ? "checkmark.square.fill" : "square")
                .font(.system(size: style.size))
                .foregroundStyle(checked ? OTTheme.toneActive : Tokens.Colors.textMuted)
                .accessibilityLabel(checked ? "Done" : "Not done")
        } else if let start {
            Text("\(start + UInt64(index)).")
                .font(Font.otUI(size: style.size).monospacedDigit())
                .foregroundStyle(Tokens.Colors.textMuted)
        } else {
            Text(depth % 2 == 0 ? "•" : "◦")
                .font(.otUI(size: style.size))
                .foregroundStyle(Tokens.Colors.textMuted)
        }
    }
}

private struct MarkdownTable: View {
    let alignments: [ColumnAlignment]
    let header: TableRow
    let rows: [TableRow]
    let style: MarkdownStyle

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            Grid(alignment: .leading, horizontalSpacing: 0, verticalSpacing: 0) {
                GridRow { cells(header, weight: .semibold, background: Tokens.Colors.surface) }
                ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                    GridRow { cells(row, weight: .regular, background: .clear) }
                }
            }
            .overlay(Rectangle().stroke(Tokens.Colors.border, lineWidth: 1))
        }
    }

    private func cells(_ row: TableRow, weight: Font.Weight, background: Color) -> some View {
        ForEach(Array(row.cells.enumerated()), id: \.offset) { column, cell in
            Text(markdownInlines(cell.content, style: InlineStyle(size: style.size, monoSize: style.monoSize, weight: weight, references: style.references)))
                .foregroundStyle(style.color)
                .otPadding(.vertical, .xs)
                .otPadding(.horizontal, .sm)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: alignment(column))
                .background(background)
                .overlay(Rectangle().stroke(Tokens.Colors.border, lineWidth: 0.5))
                .gridColumnAlignment(horizontal(column))
        }
    }

    private func horizontal(_ column: Int) -> HorizontalAlignment {
        guard column < alignments.count else { return .leading }
        switch alignments[column] {
        case .center: return .center
        case .right: return .trailing
        case .left, .none: return .leading
        }
    }

    private func alignment(_ column: Int) -> SwiftUI.Alignment {
        switch horizontal(column) {
        case .center: .center
        case .trailing: .trailing
        default: .leading
        }
    }
}

// MARK: - Inline runs

/// The marks in force while walking nested inlines.
private struct InlineStyle {
    var size: CGFloat
    var monoSize: CGFloat
    var weight: Font.Weight
    var italic = false
    var strikethrough = false
    var link: URL?
    var references: [String: ReferenceView] = [:]

    var font: Font {
        let font = Font.otUI(size: size, weight: weight)
        return italic ? font.italic() : font
    }
}

/// One AttributedString for a run of inlines: emphasis, strong, strikethrough and code become
/// attributes, a safe link becomes a `.link`, and an unsafe one stays plain text.
private func markdownInlines(_ inlines: [Inline], style: InlineStyle) -> AttributedString {
    var out = AttributedString()
    for inline in inlines {
        switch inline {
        case let .text(text):
            out += run(text, style: style)
        case let .emphasis(content):
            var inner = style
            inner.italic = true
            out += markdownInlines(content, style: inner)
        case let .strong(content):
            var inner = style
            inner.weight = .semibold
            out += markdownInlines(content, style: inner)
        case let .strikethrough(content):
            var inner = style
            inner.strikethrough = true
            out += markdownInlines(content, style: inner)
        case let .code(text):
            out += codeRun(text, style: style)
        case let .reference(id, text, isCode):
            var inner = style
            // Resolved: a link-styled run the view's OpenURLAction routes to `.openReference`.
            // Unresolved, a reference is the text it was written as.
            if style.references[id] != nil, let target = URL(string: "\(referenceScheme)://\(id)") {
                inner.link = target
            }
            out += isCode ? codeRun(text, style: inner) : run(text, style: inner)
        case let .link(url, _, content):
            var inner = style
            if markdownIsSafeLink(url: url), let target = URL(string: url) {
                inner.link = target
            }
            out += markdownInlines(content, style: inner)
        case .softBreak:
            out += run(" ", style: style)
        case .hardBreak:
            out += run("\n", style: style)
        }
    }
    return out
}

/// The URL scheme of a resolved reference's link; only `MarkdownView`'s OpenURLAction sees it.
private let referenceScheme = "ot-ref"

private func codeRun(_ text: String, style: InlineStyle) -> AttributedString {
    var code = run(text, style: style)
    code.font = .otMono(size: style.monoSize)
    code.backgroundColor = Tokens.Colors.codeBackground
    return code
}

private func run(_ text: String, style: InlineStyle) -> AttributedString {
    var run = AttributedString(text)
    run.font = style.font
    if style.strikethrough { run.strikethroughStyle = .single }
    if let link = style.link {
        run.link = link
        run.foregroundColor = OTTheme.toneActive
    }
    return run
}
