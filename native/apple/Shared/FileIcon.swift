// The glyph and tone each `FileIconKind` draws with, in one place for the `@` menu, the composer's
// mention pills and the transcript's filename pills. app-core decides the kind from the path; the
// views never look at an extension. The tones match the desktop's (`.file-icon--*` in app.css).

import SwiftUI

extension FileIconKind {
    /// The SF Symbol for the kind.
    var symbol: String {
        switch self {
        case .folder: "folder"
        case .rust: "gearshape"
        case .typeScript: "t.square"
        case .javaScript: "j.square"
        case .swift: "swift"
        case .markdown: "m.square"
        case .json: "curlybraces"
        case .config: "slider.horizontal.3"
        case .css: "number"
        case .html: "chevron.left.forwardslash.chevron.right"
        case .sql: "cylinder"
        case .shell: "terminal"
        case .image: "photo"
        case .lock: "lock"
        case .file: "doc"
        }
    }

    /// The kind's tone, from the shared tone tokens.
    var tone: Color {
        switch self {
        case .folder, .typeScript, .css: OTTheme.toneActive
        case .rust, .javaScript, .json: Tokens.Colors.toneWarning
        case .swift, .html: Tokens.Colors.toneDanger
        case .sql, .shell, .image: Tokens.Colors.toneSuccess
        case .markdown, .config, .lock, .file: Tokens.Colors.textMuted
        }
    }
}

/// A file kind's icon, tinted with its tone.
struct FileIconImage: View {
    let kind: FileIconKind

    var body: some View {
        Image(systemName: kind.symbol)
            .foregroundStyle(kind.tone)
            .accessibilityHidden(true)
    }
}

/// A sent prompt as one wrapping, selectable Text: plain text as written, each `@path` mention as
/// its type icon and its filename on a pill tint.
func promptText(_ segments: [PromptSegment]) -> Text {
    segments.reduce(Text(verbatim: "")) { text, segment in
        switch segment {
        case let .text(value):
            return text + Text(verbatim: value)
        case let .fileMention(_, label, icon):
            var name = AttributedString("\u{2009}\(label)\u{2009}")
            name.foregroundColor = OTTheme.toneActive
            name.backgroundColor = OTTheme.toneActive.opacity(Tokens.Opacity.hover)
            return text + Text(Image(systemName: icon.symbol)).foregroundStyle(icon.tone) + Text(name)
        }
    }
}

/// The full paths a prompt's mentions name, in order (the bubble's tooltip and menu).
func mentionPaths(_ segments: [PromptSegment]) -> [String] {
    segments.compactMap { segment in
        if case let .fileMention(path, _, _) = segment { return path }
        return nil
    }
}

// MARK: - The composer's `@` glyph

extension NSAttributedString.Key {
    /// On a mention's `@` (drawn clear): the icon `ComposerLayoutManager` draws over it.
    static let otMentionIcon = NSAttributedString.Key("otMentionIcon")
}

/// The value of `.otMentionIcon`.
final class MentionIconAttribute: NSObject {
    let kind: FileIconKind
    init(_ kind: FileIconKind) { self.kind = kind }
}

/// Draws a mention's type icon over its `@`, which keeps its glyph (drawn clear) so nothing moves:
/// the caret, wrapping and selection stay exactly where the plain text puts them.
final class ComposerLayoutManager: NSLayoutManager {
    override func drawGlyphs(forGlyphRange glyphsToShow: NSRange, at origin: CGPoint) {
        super.drawGlyphs(forGlyphRange: glyphsToShow, at: origin)
        guard let storage = textStorage else { return }
        let characters = characterRange(forGlyphRange: glyphsToShow, actualGlyphRange: nil)
        storage.enumerateAttribute(.otMentionIcon, in: characters) { value, range, _ in
            guard let icon = value as? MentionIconAttribute else { return }
            let glyphs = glyphRange(forCharacterRange: range, actualCharacterRange: nil)
            guard glyphs.length > 0,
                  let container = textContainer(forGlyphAt: glyphs.location, effectiveRange: nil)
            else { return }
            let glyphRect = boundingRect(forGlyphRange: glyphs, in: container)
            let line = lineFragmentRect(forGlyphAt: glyphs.location, effectiveRange: nil)
            let baseline = line.minY + location(forGlyphAt: glyphs.location).y
            let font = storage.attribute(.font, at: range.location, effectiveRange: nil) as? ComposerFont
            let pointSize = font?.pointSize ?? 13
            let side = min(glyphRect.width, pointSize * 0.95)
            let box = CGRect(
                x: origin.x + glyphRect.midX - side / 2,
                y: origin.y + baseline - side * 0.85,
                width: side,
                height: side
            )
            drawSymbol(icon.kind, in: box, pointSize: pointSize * 0.8)
        }
    }

    private func drawSymbol(_ kind: FileIconKind, in box: CGRect, pointSize: CGFloat) {
        #if os(macOS)
        let config = NSImage.SymbolConfiguration(pointSize: pointSize, weight: .regular)
            .applying(NSImage.SymbolConfiguration(paletteColors: [NSColor(kind.tone)]))
        guard let image = NSImage(systemSymbolName: kind.symbol, accessibilityDescription: nil)?
            .withSymbolConfiguration(config) else { return }
        image.draw(in: fitted(image.size, in: box), from: .zero, operation: .sourceOver,
                   fraction: 1, respectFlipped: true, hints: nil)
        #else
        let config = UIImage.SymbolConfiguration(pointSize: pointSize)
        guard let image = UIImage(systemName: kind.symbol, withConfiguration: config)?
            .withTintColor(UIColor(kind.tone), renderingMode: .alwaysOriginal) else { return }
        image.draw(in: fitted(image.size, in: box))
        #endif
    }

    /// `size` scaled to fit `box`, centred in it.
    private func fitted(_ size: CGSize, in box: CGRect) -> CGRect {
        guard size.width > 0, size.height > 0 else { return box }
        let scale = min(box.width / size.width, box.height / size.height)
        let fit = CGSize(width: size.width * scale, height: size.height * scale)
        return CGRect(x: box.midX - fit.width / 2, y: box.midY - fit.height / 2,
                      width: fit.width, height: fit.height)
    }
}
