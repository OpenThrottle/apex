// The live Markdown composer's text view (ADR-22): a native NSTextView (macOS) or UITextView (iOS)
// that draws the draft as Markdown while it is typed. The runs come from app-core's
// `composerHighlight`; Return, Tab, Backspace and paste go through `composerHandleKey` and
// `composerPaste`, so both UIs share one set of editing rules. All positions are UTF-16, which is
// what NSRange counts in. The text view keeps the draft as plain Markdown: styling is attributes only.
//
// Sizing: the view is one line tall, grows with its text and stops at `maxLines`, then scrolls. It
// measures itself in `sizeThatFits`, from the proposed width, with no inset or line-fragment padding
// (the composer's own token padding surrounds it).
//
// Restyling sets attributes on the text storage and never touches the characters, so the selection
// and the undo stack are left alone; it is skipped while an input method has marked text.

import SwiftUI

#if os(macOS)
import AppKit
typealias ComposerFont = NSFont
typealias ComposerColor = NSColor
#else
import UIKit
typealias ComposerFont = UIFont
typealias ComposerColor = UIColor
#endif

/// The Markdown composer field: the native text view plus the placeholder drawn over it.
struct LiveMarkdownField: View {
    @Binding var text: String
    let placeholder: String
    let chatRefs: [ChatRefView]
    let enabled: Bool
    let focusRequest: UInt64
    @Binding var focused: Bool
    let submit: () -> Void
    /// Set when the `@` menu is open: the menu's keys (Up, Down, Return, Tab, Esc) go here.
    var mentionKey: ((MentionKey) -> Void)?
    /// Where the caret goes when this changes (a menu pick rewrote the draft).
    var caretRequest: CaretRequest?
    /// The selection's end moved, as a UTF-16 offset.
    var onCaret: (UInt32) -> Void = { _ in }
    /// Whether a pasted issue URL may link to the chat (the composer's `canLinkPastedIssues`).
    var canLinkIssues = false
    /// A pasted issue URL to link instead of inserting it.
    var linkIssue: (String) -> Void = { _ in }
    private let scale = OTScale()

    var body: some View {
        ZStack(alignment: .topLeading) {
            if text.isEmpty {
                Text(placeholder)
                    .otFont(.body)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .allowsHitTesting(false)
            }
            LiveMarkdownTextView(
                text: $text, chatRefs: chatRefs, enabled: enabled, focusRequest: focusRequest,
                focused: $focused, textScale: scale.factor, submit: submit, mentionKey: mentionKey,
                caretRequest: caretRequest, onCaret: onCaret,
                canLinkIssues: canLinkIssues, linkIssue: linkIssue
            )
        }
    }
}

// MARK: - Styling

/// Whether the caret (a UTF-16 offset, clamped to the text) is inside an `@word`: the `@` opens the
/// text or follows whitespace, and no whitespace or second `@` sits between it and the caret. A
/// quick check of the field's own text for the keys the `@` menu takes, since the menu itself
/// shows the last render; app-core's rules (code spans, fences) stay the authority on opening it.
func caretInMentionWord(_ text: String, caret: Int) -> Bool {
    let units = Array(text.utf16)
    var at = min(max(caret, 0), units.count)
    while at > 0 {
        let unit = units[at - 1]
        if unit == 0x40 {  // @
            return at == 1 || isWhitespaceUnit(units[at - 2])
        }
        if isWhitespaceUnit(unit) { return false }
        at -= 1
    }
    return false
}

private func isWhitespaceUnit(_ unit: UInt16) -> Bool {
    guard let scalar = Unicode.Scalar(unit) else { return false }
    return scalar.properties.isWhitespace
}

/// A request to put the caret at a UTF-16 offset. `id` makes a repeat of the same offset a new request.
struct CaretRequest: Equatable {
    let id: UInt64
    let offset: Int
}

/// How the highlight runs draw, at one text size.
struct ComposerStyler {
    /// The body font size in points, already scaled for the user's text size.
    let size: CGFloat

    static let maxLines = 8

    private var monoSize: CGFloat { (size * Tokens.FontSize.mono / Tokens.FontSize.body).rounded() }
    var lineSpacing: CGFloat { max(0, (Tokens.LineHeight.body - 1.2) * size) }

    var baseFont: ComposerFont { font(size: size, bold: false, italic: false, mono: false) }

    var paragraph: NSParagraphStyle {
        let style = NSMutableParagraphStyle()
        style.lineSpacing = lineSpacing
        return style
    }

    var baseAttributes: [NSAttributedString.Key: Any] {
        [
            .font: baseFont,
            .foregroundColor: ComposerColor(Tokens.Colors.text),
            .paragraphStyle: paragraph,
        ]
    }

    /// The height of one line, spacing included.
    var lineHeight: CGFloat {
        #if os(macOS)
        NSLayoutManager().defaultLineHeight(for: baseFont) + lineSpacing
        #else
        baseFont.lineHeight + lineSpacing
        #endif
    }

    private func font(size: CGFloat, bold: Bool, italic: Bool, mono: Bool) -> ComposerFont {
        let weight: ComposerFont.Weight = bold ? .semibold : .regular
        #if os(macOS)
        var result = OTFonts.platformFont(mono: mono, size: size, weight: weight)
        if italic { result = NSFontManager.shared.convert(result, toHaveTrait: .italicFontMask) }
        #else
        var result = OTFonts.platformFont(mono: mono, size: size, weight: weight)
        if italic, let descriptor = result.fontDescriptor.withSymbolicTraits(.traitItalic) {
            result = UIFont(descriptor: descriptor, size: size)
        }
        #endif
        return result
    }

    func attributes(for style: EditorStyle) -> [NSAttributedString.Key: Any] {
        var attributes = baseAttributes
        let monospaced = style.code || style.codeBlock
        let pointSize: CGFloat
        switch style.heading {
        case 1: pointSize = (size * 1.5).rounded()
        case 2: pointSize = (size * 1.25).rounded()
        default: pointSize = monospaced ? monoSize : size
        }
        attributes[.font] = font(
            size: pointSize, bold: style.strong || style.heading > 0, italic: style.emphasis,
            mono: monospaced && style.heading == 0
        )
        if style.strikethrough {
            attributes[.strikethroughStyle] = NSUnderlineStyle.single.rawValue
        }
        if monospaced {
            attributes[.backgroundColor] = ComposerColor(Tokens.Colors.codeBackground)
        }
        if style.quote { attributes[.foregroundColor] = ComposerColor(Tokens.Colors.textMuted) }
        if style.syntax { attributes[.foregroundColor] = ComposerColor(Tokens.Colors.textMuted) }
        if style.listMarker { attributes[.foregroundColor] = ComposerColor(OTTheme.toneActive) }
        if style.link {
            attributes[.foregroundColor] = ComposerColor(OTTheme.toneActive)
            attributes[.underlineStyle] = NSUnderlineStyle.single.rawValue
        }
        if style.chip {
            attributes[.foregroundColor] = ComposerColor(OTTheme.toneActive)
            attributes[.backgroundColor] = ComposerColor(OTTheme.toneActive.opacity(0.14))
            attributes[.underlineStyle] = nil
        }
        // A file mention: a pill tint with the full path kept. Its `@` keeps its glyph, drawn
        // clear, and `ComposerLayoutManager` draws the type icon over it, so nothing moves.
        if let kind = style.mention {
            attributes[.foregroundColor] = ComposerColor(OTTheme.toneActive)
            attributes[.backgroundColor] = ComposerColor(OTTheme.toneActive.opacity(Tokens.Opacity.hover))
            attributes[.underlineStyle] = nil
            if style.mentionAt {
                attributes[.foregroundColor] = ComposerColor.clear
                attributes[.otMentionIcon] = MentionIconAttribute(kind)
            }
        }
        return attributes
    }

    /// Restyle the whole storage from the runs: attributes only, so characters, selection and undo
    /// are untouched.
    func apply(to storage: NSTextStorage) {
        let length = storage.length
        let full = NSRange(location: 0, length: length)
        storage.beginEditing()
        storage.setAttributes(baseAttributes, range: full)
        for run in composerHighlight(text: storage.string) {
            let start = Int(run.start)
            let end = min(Int(run.end), length)
            guard start < end else { continue }
            storage.setAttributes(attributes(for: run.style), range: NSRange(location: start, length: end - start))
        }
        storage.endEditing()
    }
}

/// An edit from app-core as an NSRange pair, clamped to the text.
private func clampedSelection(_ edit: EditorEdit) -> NSRange {
    let length = (edit.text as NSString).length
    let start = min(Int(edit.selectionStart), length)
    let end = min(max(Int(edit.selectionEnd), start), length)
    return NSRange(location: start, length: end - start)
}

#if os(macOS)

// MARK: - macOS

/// The NSTextView: Shift/Option-Return add a newline, Cmd-Return always sends, and paste asks
/// app-core first.
final class ComposerNSTextView: NSTextView {
    var onSubmit: (() -> Void)?
    var onPaste: ((String) -> Bool)?
    var onFocusChange: ((Bool) -> Void)?

    override func keyDown(with event: NSEvent) {
        if (event.keyCode == 36 || event.keyCode == 76), !hasMarkedText() {
            let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
            if flags.contains(.command) {
                onSubmit?()
                return
            }
            if flags.contains(.shift) || flags.contains(.option) {
                insertText("\n", replacementRange: selectedRange())
                return
            }
        }
        super.keyDown(with: event)
    }

    override func paste(_ sender: Any?) {
        if let pasted = NSPasteboard.general.string(forType: .string), onPaste?(pasted) == true { return }
        super.paste(sender)
    }

    override func becomeFirstResponder() -> Bool {
        let result = super.becomeFirstResponder()
        if result { onFocusChange?(true) }
        return result
    }

    override func resignFirstResponder() -> Bool {
        let result = super.resignFirstResponder()
        if result { onFocusChange?(false) }
        return result
    }
}

struct LiveMarkdownTextView: NSViewRepresentable {
    @Binding var text: String
    let chatRefs: [ChatRefView]
    let enabled: Bool
    let focusRequest: UInt64
    @Binding var focused: Bool
    let textScale: CGFloat
    let submit: () -> Void
    let mentionKey: ((MentionKey) -> Void)?
    let caretRequest: CaretRequest?
    let onCaret: (UInt32) -> Void
    let canLinkIssues: Bool
    let linkIssue: (String) -> Void

    private var styler: ComposerStyler { ComposerStyler(size: (Tokens.FontSize.body * textScale).rounded()) }

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeNSView(context: Context) -> NSScrollView {
        let storage = NSTextStorage()
        let layout = ComposerLayoutManager()
        storage.addLayoutManager(layout)
        let container = NSTextContainer(size: NSSize(width: 0, height: CGFloat.greatestFiniteMagnitude))
        container.lineFragmentPadding = 0
        container.widthTracksTextView = true
        layout.addTextContainer(container)

        let textView = ComposerNSTextView(frame: .zero, textContainer: container)
        textView.delegate = context.coordinator
        textView.isRichText = false
        textView.importsGraphics = false
        textView.allowsUndo = true
        textView.drawsBackground = false
        textView.textContainerInset = .zero
        textView.isVerticallyResizable = true
        textView.isHorizontallyResizable = false
        textView.autoresizingMask = [.width]
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.isAutomaticSpellingCorrectionEnabled = false
        textView.setAccessibilityLabel("Message")
        textView.onSubmit = { [weak coordinator = context.coordinator] in coordinator?.parent.submit() }
        textView.onPaste = { [weak coordinator = context.coordinator, weak textView] pasted in
            guard let coordinator, let textView else { return false }
            return coordinator.paste(pasted, into: textView)
        }
        textView.onFocusChange = { [weak coordinator = context.coordinator] now in
            DispatchQueue.main.async { coordinator?.parent.focused = now }
        }

        let scroll = NSScrollView()
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.hasHorizontalScroller = false
        scroll.borderType = .noBorder
        scroll.documentView = textView
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        let coordinator = context.coordinator
        coordinator.parent = self
        guard let textView = scroll.documentView as? ComposerNSTextView else { return }
        textView.isEditable = enabled
        textView.isSelectable = enabled
        textView.alphaValue = enabled ? 1 : 0.6
        var restyle = false
        if textView.string != text {
            // A draft taken from the model: a fresh baseline, so undo cannot resurrect old text.
            textView.string = text
            textView.undoManager?.removeAllActions()
            restyle = true
        }
        if coordinator.styledSize != styler.size { restyle = true }
        if restyle { coordinator.restyle(textView) }
        if let request = caretRequest, request.id != coordinator.lastCaretRequest {
            coordinator.lastCaretRequest = request.id
            let length = (textView.string as NSString).length
            textView.setSelectedRange(NSRange(location: min(max(request.offset, 0), length), length: 0))
        }
        if focusRequest != 0, coordinator.lastFocusRequest != focusRequest {
            coordinator.lastFocusRequest = focusRequest
            DispatchQueue.main.async { textView.window?.makeFirstResponder(textView) }
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView scroll: NSScrollView, context: Context) -> CGSize? {
        guard let textView = scroll.documentView as? NSTextView,
              let container = textView.textContainer, let layout = textView.layoutManager
        else { return nil }
        let width = proposal.width ?? 200
        // SwiftUI asks again on every layout pass of the screen around the field, dozens of times
        // per update while a reply streams; laying the text out each time cost more than the rest
        // of the chat screen. The answer only changes with the text, its styling and the width.
        let coordinator = context.coordinator
        let key = Coordinator.MeasureKey(text: textView.string, size: styler.size)
        if coordinator.measureKey != key {
            coordinator.measureKey = key
            coordinator.measured = [:]
        }
        if let size = coordinator.measured[width] { return size }
        container.size = NSSize(width: width, height: CGFloat.greatestFiniteMagnitude)
        layout.ensureLayout(for: container)
        let line = styler.lineHeight
        let content = max(layout.usedRect(for: container).height, line)
        let size = CGSize(width: width, height: min(content, line * CGFloat(ComposerStyler.maxLines)).rounded(.up))
        coordinator.measured[width] = size
        return size
    }

    final class Coordinator: NSObject, NSTextViewDelegate {
        var parent: LiveMarkdownTextView
        var lastFocusRequest: UInt64 = 0
        var lastCaretRequest: UInt64 = 0
        var styledSize: CGFloat = 0
        /// What `sizeThatFits` measured, by proposed width, for the text and size in `measureKey`.
        var measured: [CGFloat: CGSize] = [:]
        var measureKey: MeasureKey?

        struct MeasureKey: Equatable {
            let text: String
            let size: CGFloat
        }

        init(_ parent: LiveMarkdownTextView) { self.parent = parent }

        func restyle(_ textView: NSTextView) {
            guard !textView.hasMarkedText(), let storage = textView.textStorage else { return }
            let styler = parent.styler
            styledSize = styler.size
            styler.apply(to: storage)
            textView.typingAttributes = styler.baseAttributes
        }

        func textDidChange(_ notification: Notification) {
            guard let textView = notification.object as? NSTextView else { return }
            restyle(textView)
            if parent.text != textView.string { parent.text = textView.string }
        }

        func textViewDidChangeSelection(_ notification: Notification) {
            guard let textView = notification.object as? NSTextView else { return }
            let range = textView.selectedRange()
            let caret = UInt32(clamping: range.location + range.length)
            // Deferred: the selection also changes while SwiftUI is updating this view.
            DispatchQueue.main.async { [weak self] in self?.parent.onCaret(caret) }
        }

        func textView(_ textView: NSTextView, doCommandBy selector: Selector) -> Bool {
            guard !textView.hasMarkedText() else { return false }
            // The `@` menu, while it is open, takes the keys it names.
            // Return and Tab only while the caret is still inside an `@word` of the text now.
            let selected = textView.selectedRange()
            let inWord = caretInMentionWord(textView.string, caret: selected.location + selected.length)
            if let mentionKey = parent.mentionKey,
               inWord || ![#selector(NSResponder.insertNewline(_:)), #selector(NSResponder.insertTab(_:))].contains(selector) {
                switch selector {
                case #selector(NSResponder.moveUp(_:)): mentionKey(.up)
                case #selector(NSResponder.moveDown(_:)): mentionKey(.down)
                case #selector(NSResponder.insertNewline(_:)), #selector(NSResponder.insertTab(_:)):
                    mentionKey(.accept)
                case #selector(NSResponder.cancelOperation(_:)): mentionKey(.dismiss)
                default: break
                }
                if [#selector(NSResponder.moveUp(_:)), #selector(NSResponder.moveDown(_:)),
                    #selector(NSResponder.insertNewline(_:)), #selector(NSResponder.insertTab(_:)),
                    #selector(NSResponder.cancelOperation(_:))].contains(selector) {
                    return true
                }
            }
            let key: EditorKey
            switch selector {
            case #selector(NSResponder.insertNewline(_:)): key = .enter
            case #selector(NSResponder.insertTab(_:)): key = .tab
            case #selector(NSResponder.insertBacktab(_:)): key = .shiftTab
            case #selector(NSResponder.deleteBackward(_:)): key = .backspace
            case #selector(NSResponder.deleteForward(_:)): key = .delete
            default: return false
            }
            let range = textView.selectedRange()
            switch composerHandleKey(
                text: textView.string, selectionStart: UInt32(range.location),
                selectionEnd: UInt32(range.location + range.length), key: key
            ) {
            case .send:
                parent.submit()
                return true
            case let .edit(edit):
                apply(edit, to: textView)
                return true
            case .ignore:
                return false
            }
        }

        func paste(_ pasted: String, into textView: NSTextView) -> Bool {
            let range = textView.selectedRange()
            switch composerPasteAction(
                text: textView.string, selectionStart: UInt32(range.location),
                selectionEnd: UInt32(range.location + range.length), pasted: pasted,
                chats: parent.chatRefs, canLinkIssues: parent.canLinkIssues
            ) {
            case let .edit(edit):
                apply(edit, to: textView)
                return true
            case let .linkIssue(url):
                parent.linkIssue(url)
                return true
            case .insert:
                return false
            }
        }

        /// Replace the whole text through the text view, so it is one undoable change.
        private func apply(_ edit: EditorEdit, to textView: NSTextView) {
            let full = NSRange(location: 0, length: (textView.string as NSString).length)
            guard textView.shouldChangeText(in: full, replacementString: edit.text) else { return }
            textView.textStorage?.replaceCharacters(in: full, with: edit.text)
            textView.setSelectedRange(clampedSelection(edit))
            textView.didChangeText()
        }
    }
}

#else

// MARK: - iOS

final class ComposerUITextView: UITextView {
    var onPaste: ((String) -> Bool)?
    /// Set while the `@` menu is open: a hardware keyboard's menu keys go here.
    var onMentionKey: ((MentionKey) -> Void)?

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        if let onMentionKey, markedTextRange == nil {
            var handled = false
            for press in presses {
                switch press.key?.keyCode {
                case .keyboardUpArrow: onMentionKey(.up); handled = true
                case .keyboardDownArrow: onMentionKey(.down); handled = true
                case .keyboardReturnOrEnter, .keyboardTab: onMentionKey(.accept); handled = true
                case .keyboardEscape: onMentionKey(.dismiss); handled = true
                default: break
                }
            }
            if handled { return }
        }
        super.pressesBegan(presses, with: event)
    }

    override func paste(_ sender: Any?) {
        if let pasted = UIPasteboard.general.string, onPaste?(pasted) == true { return }
        super.paste(sender)
    }
}

struct LiveMarkdownTextView: UIViewRepresentable {
    @Binding var text: String
    let chatRefs: [ChatRefView]
    let enabled: Bool
    let focusRequest: UInt64
    @Binding var focused: Bool
    let textScale: CGFloat
    let submit: () -> Void
    let mentionKey: ((MentionKey) -> Void)?
    let caretRequest: CaretRequest?
    let onCaret: (UInt32) -> Void
    let canLinkIssues: Bool
    let linkIssue: (String) -> Void

    /// Touch screens draw the body token one step larger, as `otFont` does.
    private var styler: ComposerStyler {
        ComposerStyler(size: ((Tokens.FontSize.body + 2) * textScale).rounded())
    }

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> ComposerUITextView {
        // TextKit 1 with our layout manager, which draws a mention's icon over its `@`.
        let storage = NSTextStorage()
        let layout = ComposerLayoutManager()
        storage.addLayoutManager(layout)
        let container = NSTextContainer(size: CGSize(width: 0, height: CGFloat.greatestFiniteMagnitude))
        container.widthTracksTextView = true
        layout.addTextContainer(container)
        context.coordinator.storage = storage
        let textView = ComposerUITextView(frame: .zero, textContainer: container)
        textView.delegate = context.coordinator
        textView.backgroundColor = .clear
        textView.textContainerInset = .zero
        textView.textContainer.lineFragmentPadding = 0
        textView.autocorrectionType = .no
        textView.smartQuotesType = .no
        textView.smartDashesType = .no
        textView.isScrollEnabled = true
        textView.accessibilityLabel = "Message"
        textView.onPaste = { [weak coordinator = context.coordinator, weak textView] pasted in
            guard let coordinator, let textView else { return false }
            return coordinator.paste(pasted, into: textView)
        }
        return textView
    }

    func updateUIView(_ textView: ComposerUITextView, context: Context) {
        let coordinator = context.coordinator
        coordinator.parent = self
        textView.isEditable = enabled
        textView.alpha = enabled ? 1 : 0.6
        textView.onMentionKey = mentionKey
        var restyle = false
        if textView.text != text {
            textView.text = text
            textView.undoManager?.removeAllActions()
            restyle = true
        }
        if coordinator.styledSize != styler.size { restyle = true }
        if restyle { coordinator.restyle(textView) }
        if let request = caretRequest, request.id != coordinator.lastCaretRequest {
            coordinator.lastCaretRequest = request.id
            let length = (textView.text as NSString).length
            textView.selectedRange = NSRange(location: min(max(request.offset, 0), length), length: 0)
        }
        if focusRequest != 0, coordinator.lastFocusRequest != focusRequest {
            coordinator.lastFocusRequest = focusRequest
            DispatchQueue.main.async { textView.becomeFirstResponder() }
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView textView: ComposerUITextView, context: Context) -> CGSize? {
        let width = proposal.width ?? 200
        let line = styler.lineHeight
        let content = max(textView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height, line)
        return CGSize(width: width, height: min(content, line * CGFloat(ComposerStyler.maxLines)).rounded(.up))
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: LiveMarkdownTextView
        var lastFocusRequest: UInt64 = 0
        var lastCaretRequest: UInt64 = 0
        var styledSize: CGFloat = 0
        /// The text storage: a text view built on its own container does not keep it alive.
        var storage: NSTextStorage?
        /// True while an app-core edit is applied, so the delegate lets it through.
        private var applying = false

        init(_ parent: LiveMarkdownTextView) { self.parent = parent }

        func restyle(_ textView: UITextView) {
            guard textView.markedTextRange == nil else { return }
            let styler = parent.styler
            styledSize = styler.size
            let selection = textView.selectedRange
            styler.apply(to: textView.textStorage)
            textView.selectedRange = selection
            textView.typingAttributes = styler.baseAttributes
        }

        func textViewDidChange(_ textView: UITextView) {
            restyle(textView)
            if parent.text != textView.text { parent.text = textView.text }
        }

        func textViewDidChangeSelection(_ textView: UITextView) {
            let range = textView.selectedRange
            let caret = UInt32(clamping: range.location + range.length)
            // Deferred: the selection also changes while SwiftUI is updating this view.
            DispatchQueue.main.async { [weak self] in self?.parent.onCaret(caret) }
        }

        func textViewDidBeginEditing(_ textView: UITextView) {
            DispatchQueue.main.async { self.parent.focused = true }
        }

        func textViewDidEndEditing(_ textView: UITextView) {
            DispatchQueue.main.async { self.parent.focused = false }
        }

        func textView(_ textView: UITextView, shouldChangeTextIn range: NSRange, replacementText replacement: String) -> Bool {
            guard !applying, textView.markedTextRange == nil else { return true }
            // The on-screen Return picks the highlighted file while the `@` menu is open.
            let caretAt = textView.selectedRange.location + textView.selectedRange.length
            if replacement == "\n", let mentionKey = parent.mentionKey,
               caretInMentionWord(textView.text, caret: caretAt) {
                mentionKey(.accept)
                return false
            }
            let selection = textView.selectedRange
            let outcome: KeyOutcome
            if replacement == "\n" {
                outcome = composerHandleKey(
                    text: textView.text, selectionStart: UInt32(range.location),
                    selectionEnd: UInt32(range.location + range.length), key: .enter
                )
            } else if replacement.isEmpty, range.length >= 1, selection.length == 0 {
                // Backspace over a chip: the caret sits at the end of the deleted range.
                let caret = UInt32(range.location + range.length)
                outcome = composerHandleKey(
                    text: textView.text, selectionStart: caret, selectionEnd: caret, key: .backspace
                )
            } else {
                return true
            }
            switch outcome {
            case .send:
                // On a phone Return is a newline, as in the plain field: the send button sends.
                return true
            case let .edit(edit):
                apply(edit, to: textView)
                return false
            case .ignore:
                return true
            }
        }

        func paste(_ pasted: String, into textView: UITextView) -> Bool {
            let range = textView.selectedRange
            switch composerPasteAction(
                text: textView.text, selectionStart: UInt32(range.location),
                selectionEnd: UInt32(range.location + range.length), pasted: pasted,
                chats: parent.chatRefs, canLinkIssues: parent.canLinkIssues
            ) {
            case let .edit(edit):
                apply(edit, to: textView)
                return true
            case let .linkIssue(url):
                parent.linkIssue(url)
                return true
            case .insert:
                return false
            }
        }

        /// Replace the whole text through the text input, so it is one undoable change.
        private func apply(_ edit: EditorEdit, to textView: UITextView) {
            applying = true
            defer { applying = false }
            if let all = textView.textRange(from: textView.beginningOfDocument, to: textView.endOfDocument) {
                textView.replace(all, withText: edit.text)
            }
            textView.selectedRange = clampedSelection(edit)
            textViewDidChange(textView)
        }
    }
}

#endif
