// Markdown, drawn from the ot-markdown tree the views carry (ADR-23), never parsed here.
// The Dioxus renderer (crates/ui/src/markdown.rs) draws the same tree; keep the two in step by
// structure, not pixels. Inline runs become one AttributedString per paragraph, so text wraps and
// selects naturally; blocks stack. A link is tappable only when `markdownIsSafeLink` allows it.

import SwiftUI

struct MarkdownView: View {
    let doc: Document
    @Environment(\.otTextScale) private var textScale
    /// Dynamic Type's factor on iOS (1 on macOS), applied like `otFont` applies it.
    @ScaledMetric(relativeTo: .body) private var dynamicType: CGFloat = 1

    var body: some View {
        MarkdownBlocks(blocks: doc.blocks, style: MarkdownStyle(textScale: textScale * dynamicType), depth: 0)
            .environment(\.openURL, OpenURLAction { url in
                markdownIsSafeLink(url: url.absoluteString) ? .systemAction : .discarded
            })
    }
}

/// Sizes and colours for one rendering, from the generated tokens.
private struct MarkdownStyle {
    /// The user's text size times Dynamic Type: every size below follows it.
    var textScale: CGFloat = 1
    /// Inside a quote: text is muted, like the Dioxus blockquote.
    var quoted = false

    var size: CGFloat { scaled(Tokens.FontSize.body) }
    var monoSize: CGFloat { scaled(Tokens.FontSize.mono) }
    var color: Color { quoted ? Tokens.Colors.textMuted : Tokens.Colors.text }

    var inQuote: MarkdownStyle {
        var style = self
        style.quoted = true
        return style
    }
    var blockSpacing: CGFloat { Tokens.Space.sm }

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
        VStack(alignment: .leading, spacing: style.blockSpacing) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in
                MarkdownBlock(block: block, style: style, depth: depth)
            }
        }
    }
}

private struct MarkdownBlock: View {
    let block: Block
    let style: MarkdownStyle
    let depth: Int

    var body: some View {
        switch block {
        case let .heading(level, content):
            Text(attributed(content, size: style.headingSize(level), weight: .semibold))
                .foregroundStyle(level >= 6 ? Tokens.Colors.textMuted : style.color)
                .padding(.top, Tokens.Space.xs)
                .textSelection(.enabled)
        case let .paragraph(content):
            paragraph(content)
        case let .list(start, tight, items):
            MarkdownList(start: start, tight: tight, items: items, style: style, depth: depth)
        case let .quote(blocks):
            MarkdownBlocks(blocks: blocks, style: style.inQuote, depth: depth + 1)
                .padding(.leading, Tokens.Space.md)
                .overlay(alignment: .leading) {
                    Rectangle().fill(Tokens.Colors.quoteRule).frame(width: 3)
                }
        case let .code(_, text):
            ScrollView(.horizontal, showsIndicators: false) {
                Text(text)
                    .font(.system(size: style.monoSize, design: .monospaced))
                    .foregroundStyle(style.color)
                    .fixedSize()
                    .textSelection(.enabled)
                    .padding(.vertical, Tokens.Space.sm)
                    .padding(.horizontal, Tokens.Space.md)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Tokens.Colors.codeBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
        case let .table(alignments, header, rows):
            MarkdownTable(alignments: alignments, header: header, rows: rows, style: style)
        case .rule:
            Rectangle().fill(Tokens.Colors.border).frame(height: 1)
        }
    }

    private func paragraph(_ content: [Inline]) -> some View {
        Text(attributed(content, size: style.size))
            .foregroundStyle(style.color)
            .fixedSize(horizontal: false, vertical: true)
            .textSelection(.enabled)
    }

    private func attributed(_ content: [Inline], size: CGFloat, weight: Font.Weight = .regular) -> AttributedString {
        markdownInlines(content, style: InlineStyle(size: size, monoSize: style.monoSize, weight: weight))
    }
}

private struct MarkdownList: View {
    let start: UInt64?
    let tight: Bool
    let items: [ListItem]
    let style: MarkdownStyle
    let depth: Int

    var body: some View {
        VStack(alignment: .leading, spacing: tight ? Tokens.Space.xs : style.blockSpacing) {
            ForEach(Array(items.enumerated()), id: \.offset) { index, item in
                HStack(alignment: .firstTextBaseline, spacing: Tokens.Space.sm) {
                    marker(index: index, checked: item.checked)
                    MarkdownBlocks(blocks: item.blocks, style: style, depth: depth + 1)
                }
            }
        }
        .padding(.leading, Tokens.Space.xs)
    }

    @ViewBuilder
    private func marker(index: Int, checked: Bool?) -> some View {
        if let checked {
            Image(systemName: checked ? "checkmark.square.fill" : "square")
                .font(.system(size: style.size))
                .foregroundStyle(checked ? Tokens.Colors.toneActive : Tokens.Colors.textMuted)
                .accessibilityLabel(checked ? "Done" : "Not done")
        } else if let start {
            Text("\(start + UInt64(index)).")
                .font(.system(size: style.size).monospacedDigit())
                .foregroundStyle(Tokens.Colors.textMuted)
        } else {
            Text(depth % 2 == 0 ? "•" : "◦")
                .font(.system(size: style.size))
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
            Text(markdownInlines(cell.content, style: InlineStyle(size: style.size, monoSize: style.monoSize, weight: weight)))
                .foregroundStyle(style.color)
                .textSelection(.enabled)
                .padding(.vertical, Tokens.Space.xs)
                .padding(.horizontal, Tokens.Space.sm)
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

    var font: Font {
        let font = Font.system(size: size, weight: weight)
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
            var code = run(text, style: style)
            code.font = .system(size: style.monoSize, design: .monospaced)
            code.backgroundColor = Tokens.Colors.codeBackground
            out += code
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

private func run(_ text: String, style: InlineStyle) -> AttributedString {
    var run = AttributedString(text)
    run.font = style.font
    if style.strikethrough { run.strikethroughStyle = .single }
    if let link = style.link {
        run.link = link
        run.foregroundColor = Tokens.Colors.toneActive
    }
    return run
}
