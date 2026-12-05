// The terminal panel (plan 69db36ec), macOS only: a resizable strip under the current screen with one
// tab per terminal, drawn with SwiftTerm. Every string and `can_*` flag arrives in the
// `TerminalPanelView`; this file only draws and sends intents. The view carries where a terminal's
// buffer stands (`epoch`, `endOffset`); the widget pulls the bytes it has not drawn with
// `AppHandle.terminalBytes` and feeds them in, and sends keystrokes (`terminalInput`) and its grid
// size (`resizeTerminal`) back. Only the focused terminal has a widget: a tab switch draws the new
// one from the start of its buffer.

#if os(macOS)
import AppKit
import SwiftTerm
import SwiftUI

/// Marks a terminal widget, so a window-wide key handler can leave its keys to the terminal.
protocol OTTerminalResponder {}

// MARK: - Panel

struct TerminalPanel: View {
    let panel: TerminalPanelView
    @ObservedObject var model: AppModel
    /// The dragged height; 0 until the user drags, when the default (in text units) applies.
    @AppStorage("terminalPanelHeight") private var storedHeight = 0.0
    @State private var dragStart: CGFloat?
    private let scale = OTScale()

    private var height: CGFloat {
        storedHeight > 0 ? CGFloat(storedHeight) : scale(280)
    }

    var body: some View {
        VStack(spacing: 0) {
            bar
            if let banner = panel.banner { Banner(text: banner, tone: .danger) }
            if let terminal = panel.terminal {
                TerminalBody(terminal: terminal, model: model)
                TerminalStatusLine(terminal: terminal)
            } else {
                OTVStack(spacing: .md) {
                    Text(panel.emptyText)
                        .otFont(.body)
                        .foregroundStyle(Tokens.Colors.textMuted)
                    Button(panel.newTerminalLabel) { model.send(.newTerminal) }
                        .buttonStyle(.borderedProminent)
                        .disabled(!panel.canNewTerminal)
                        .help(panel.newTerminalDisabledReason ?? "\(panel.newTerminalLabel) (\(panel.newTerminalShortcut))")
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .frame(height: height)
        .background(Tokens.Colors.surface)
        .overlay(alignment: .top) { resizeHandle }
        .overlay(alignment: .top) { Divider() }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Terminal")
    }

    private var bar: some View {
        OTHStack(spacing: .sm) {
            ScrollView(.horizontal, showsIndicators: false) {
                OTHStack(spacing: .xs) {
                    ForEach(panel.tabs, id: \.terminalId) { tab in
                        TerminalTabButton(tab: tab, send: model.send)
                    }
                }
            }
            Button { model.send(.newTerminal) } label: {
                Image(systemName: "plus")
            }
            .buttonStyle(.borderless)
            .disabled(!panel.canNewTerminal)
            .help(panel.newTerminalDisabledReason ?? "\(panel.newTerminalLabel) (\(panel.newTerminalShortcut))")
            .accessibilityLabel(panel.newTerminalLabel)
            if let terminal = panel.terminal {
                Button("Stop") { model.send(.stopTerminal(terminalId: terminal.terminalId)) }
                    .disabled(!terminal.canStop)
                    .help(terminal.stopDisabledReason ?? "Stop the command")
                Button("Restart") { model.send(.restartTerminal(terminalId: terminal.terminalId)) }
                    .disabled(!terminal.canRestart)
                    .help(terminal.restartDisabledReason ?? "Run the command again")
            }
            Button { model.send(.toggleTerminalPanel) } label: {
                Image(systemName: "chevron.down")
            }
            .buttonStyle(.borderless)
            .help("Hide terminal (⌘J)")
            .accessibilityLabel("Hide terminal")
        }
        .controlSize(.small)
        .otFont(.caption)
        .otPadding(.vertical, .xs)
        .otPadding(.horizontal, .md)
        .overlay(alignment: .bottom) { Divider() }
    }

    /// The top edge: dragging it up or down sets the height, which is kept across launches.
    private var resizeHandle: some View {
        Color.clear
            .frame(height: 6)
            .contentShape(Rectangle())
            .offset(y: -3)
            .onHover { inside in
                if inside { NSCursor.resizeUpDown.push() } else { NSCursor.pop() }
            }
            .gesture(
                DragGesture(minimumDistance: 1, coordinateSpace: .global)
                    .onChanged { drag in
                        let start = dragStart ?? height
                        dragStart = start
                        let limit = (NSApp.keyWindow?.frame.height ?? 800) * 0.8
                        storedHeight = Double(min(limit, max(120, start - drag.translation.height)))
                    }
                    .onEnded { _ in dragStart = nil }
            )
            .accessibilityHidden(true)
    }
}

private struct TerminalTabButton: View {
    let tab: TerminalTabView
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .xs) {
            Button { send(.focusTerminal(terminalId: tab.terminalId)) } label: {
                OTHStack(spacing: .sm) {
                    StatusDot(tone: tab.tone, active: tab.running)
                    Text(tab.title).lineLimit(1)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(tab.subtitle.map { "\($0) · \(tab.statusLabel)" } ?? tab.statusLabel)
            Button { send(.dismissTerminal(terminalId: tab.terminalId)) } label: {
                Image(systemName: "xmark").font(.system(size: Tokens.FontSize.caption - 2, weight: .semibold))
            }
            .buttonStyle(.plain)
            .disabled(!tab.canDismiss)
            .help("Close")
            .accessibilityLabel("Close \(tab.title)")
        }
        .otFont(.caption)
        .foregroundStyle(tab.focused ? Tokens.Colors.text : Tokens.Colors.textMuted)
        .otPadding(.vertical, .xs)
        .otPadding(.horizontal, .sm)
        .background(
            tab.focused ? Tokens.Colors.surfaceRaised : Color.clear,
            in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
        )
        .overlay(
            RoundedRectangle(cornerRadius: Tokens.Radius.sm)
                .stroke(tab.focused ? Tokens.Colors.border : Color.clear)
        )
        .accessibilityAddTraits(tab.focused ? .isSelected : [])
    }
}

/// The line under the widget: how the command stands, how it ended, and the command itself.
private struct TerminalStatusLine: View {
    let terminal: TerminalView

    var body: some View {
        OTHStack(spacing: .sm) {
            StatusDot(tone: terminal.tone, active: terminal.running)
            Text(terminal.statusLabel).fontWeight(.semibold).foregroundStyle(Tokens.Colors.text)
            if let exit = terminal.exitLabel { Text(exit) }
            if terminal.stale { Text("Out of date: OpenThrottle is not connected") }
            OTSpacer(minLength: .sm)
            Text(terminal.command)
                .otFont(.caption, design: .monospaced)
                .lineLimit(1)
                .truncationMode(.middle)
                .help(terminal.cwd)
        }
        .otFont(.caption)
        .foregroundStyle(Tokens.Colors.textMuted)
        .otPadding(.vertical, .xs)
        .otPadding(.horizontal, .md)
        .overlay(alignment: .top) { Divider() }
    }
}

private struct TerminalBody: View {
    let terminal: TerminalView
    @ObservedObject var model: AppModel

    var body: some View {
        ZStack(alignment: .topTrailing) {
            // Keyed by the terminal, so a tab switch mounts a fresh widget.
            TerminalWidget(view: terminal, model: model)
                .id(terminal.terminalId)
                .otPadding(.leading, .sm)
                .otPadding(.top, .xs)
                .background(Tokens.Colors.logBackground)
            if terminal.loading {
                note("Connecting…", color: Tokens.Colors.textMuted)
            }
            if let error = terminal.error {
                note(error, color: Tokens.Colors.toneDanger)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func note(_ text: String, color: SwiftUI.Color) -> some View {
        Text(text)
            .otFont(.caption)
            .foregroundStyle(color)
            .otPadding(.top, .sm)
            .otPadding(.trailing, .md)
    }
}

// MARK: - SwiftTerm widget

/// SwiftTerm's view, marked for the key handlers.
final class OTTerminalView: SwiftTerm.TerminalView, OTTerminalResponder {
    /// Take the keyboard the first time the view is in a window: a new or focused tab.
    var focusWhenInWindow = true

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if focusWhenInWindow, let window {
            focusWhenInWindow = false
            window.makeFirstResponder(self)
        }
    }

    // With the Metal renderer a click lands on SwiftTerm's Metal surface, which does not take the
    // keyboard and hands the click up to this view: take the keyboard here.
    override func mouseDown(with event: NSEvent) {
        if window?.firstResponder !== self { window?.makeFirstResponder(self) }
        super.mouseDown(with: event)
    }
}

private struct TerminalWidget: NSViewRepresentable {
    let view: TerminalView
    let model: AppModel
    // Read so a light/dark switch or a change on Settings › Terminal re-runs `updateNSView`, which
    // re-themes the widget.
    @Environment(\.colorScheme) private var colorScheme
    @Environment(AppearanceStore.self) private var store

    func makeCoordinator() -> Coordinator { Coordinator(terminalId: view.terminalId, model: model) }

    func makeNSView(context: Context) -> OTTerminalView {
        let widget = OTTerminalView(frame: .zero)
        widget.terminalDelegate = context.coordinator
        context.coordinator.widget = widget
        // Option stays Option, so the keyboard layout composes its characters; SwiftTerm still
        // sends ⌥← and ⌥→ as word movement (ESC b, ESC f), as the Dioxus terminal does.
        widget.optionAsMetaKey = false
        // Metal where the Mac has it; SwiftTerm keeps drawing with CoreGraphics when it throws.
        try? widget.setUseMetal(true)
        theme(widget, context.coordinator)
        return widget
    }

    func updateNSView(_ widget: OTTerminalView, context: Context) {
        theme(widget, context.coordinator)
        context.coordinator.update(view)
    }

    /// Applies app-core's resolved look (Settings › Terminal: font, size and theme, or the app's own
    /// tokens under "Follow app"), and only when it changed, since this runs on every redraw.
    @MainActor
    private func theme(_ widget: OTTerminalView, _ coordinator: Coordinator) {
        let look = appearanceTerminalView(prefs: store.prefs, dark: colorScheme == .dark)
        guard look != coordinator.look else { return }
        coordinator.look = look
        let size = CGFloat(look.fontSize)
        widget.font = look.fontFamily.flatMap { NSFont(name: $0, size: size) }
            ?? NSFont.monospacedSystemFont(ofSize: size, weight: .regular)
        widget.nativeBackgroundColor = Self.color(look.background)
        widget.nativeForegroundColor = Self.color(look.foreground)
        widget.caretColor = Self.color(look.cursor)
        widget.selectedTextBackgroundColor = Self.color(look.selection)
        widget.installColors(look.ansi.map(Self.ansi))
    }

    /// `#RRGGBB` or `#RRGGBBAA` in sRGB; app-core only sends well-formed colours.
    private static func color(_ hex: String) -> NSColor {
        let digits = hex.hasPrefix("#") ? String(hex.dropFirst()) : hex
        let value = UInt64(digits, radix: 16) ?? 0
        let alpha = digits.count == 8 ? CGFloat(value & 0xFF) / 255 : 1
        let rgb = digits.count == 8 ? value >> 8 : value
        return NSColor(
            srgbRed: CGFloat((rgb >> 16) & 0xFF) / 255, green: CGFloat((rgb >> 8) & 0xFF) / 255,
            blue: CGFloat(rgb & 0xFF) / 255, alpha: alpha
        )
    }

    private static func ansi(_ hex: String) -> SwiftTerm.Color {
        let rgb = color(hex)
        func channel(_ value: CGFloat) -> UInt16 { UInt16((max(0, min(1, value)) * 65535).rounded()) }
        return SwiftTerm.Color(
            red: channel(rgb.redComponent), green: channel(rgb.greenComponent),
            blue: channel(rgb.blueComponent)
        )
    }

    /// Keeps what has been drawn and speaks for the widget.
    @MainActor
    final class Coordinator: NSObject, TerminalViewDelegate {
        let terminalId: String
        let model: AppModel
        weak var widget: OTTerminalView?
        /// The look last applied, so a redraw that changes nothing leaves the widget alone.
        var look: TerminalAppearanceView?
        private var drawn: (epoch: UInt64, end: UInt64) = (0, 0)
        private var canInput = true
        /// The bytes sent to the widget per call, so a full 8 MiB buffer is not one long stall.
        private static let chunk = 256 * 1024

        init(terminalId: String, model: AppModel) {
            self.terminalId = terminalId
            self.model = model
        }

        /// Draws what the view says is new: from the start after a new epoch, else from the last
        /// offset drawn.
        func update(_ view: TerminalView) {
            canInput = view.canInput
            guard let widget,
                  let bytes = model.terminalBytes(
                      terminalId: terminalId, epoch: drawn.epoch, from: drawn.end)
            else { return }
            if bytes.epoch == drawn.epoch && bytes.end == drawn.end && !bytes.reset { return }
            if bytes.reset { widget.resetToInitialState() }
            let data = [UInt8](bytes.bytes)
            var start = 0
            while start < data.count {
                let end = min(start + Self.chunk, data.count)
                widget.feed(byteArray: data[start..<end])
                start = end
            }
            drawn = (bytes.epoch, bytes.end)
        }

        func sizeChanged(source: SwiftTerm.TerminalView, newCols: Int, newRows: Int) {
            guard newCols > 0, newRows > 0 else { return }
            model.send(.resizeTerminal(
                terminalId: terminalId, rows: UInt16(clamping: newRows), cols: UInt16(clamping: newCols)))
        }

        func send(source: SwiftTerm.TerminalView, data: ArraySlice<UInt8>) {
            guard canInput else { return }
            model.send(.terminalInput(terminalId: terminalId, data: Data(data)))
        }

        func setTerminalTitle(source: SwiftTerm.TerminalView, title: String) {}
        func hostCurrentDirectoryUpdate(source: SwiftTerm.TerminalView, directory: String?) {}
        func scrolled(source: SwiftTerm.TerminalView, position: Double) {}
        func rangeChanged(source: SwiftTerm.TerminalView, startY: Int, endY: Int) {}
        func requestOpenLink(source: SwiftTerm.TerminalView, request: TerminalLinkRequest) {}
    }
}

/// The toolbar button that shows or hides the panel, with the number of terminals still running.
struct TerminalToggle: View {
    let panel: TerminalPanelView
    let toggle: () -> Void

    var body: some View {
        Button(action: toggle) {
            OTHStack(spacing: .xs) {
                Image(systemName: "terminal")
                if panel.runningCount > 0 {
                    Text("\(panel.runningCount)")
                        .otFont(.caption, weight: .semibold)
                        .monospacedDigit()
                        .foregroundStyle(OTTheme.toneActive)
                }
            }
        }
        .help(panel.open ? "Hide terminal (⌘J)" : "Show terminal (⌘J)")
        .accessibilityLabel(panel.open ? "Hide terminal" : "Show terminal")
        .accessibilityValue(panel.runningCount > 0 ? "\(panel.runningCount) running" : "")
    }
}

/// Puts the panel under a screen's content while it is open.
extension View {
    func terminalPanel(_ model: AppModel) -> some View {
        safeAreaInset(edge: .bottom, spacing: 0) {
            if let panel = model.view?.terminalPanel, panel.open {
                TerminalPanel(panel: panel, model: model)
            }
        }
    }
}
#endif
