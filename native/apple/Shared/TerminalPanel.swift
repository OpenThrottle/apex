// The terminal panel (plan 69db36ec), macOS only: a resizable strip under the current screen with one
// tab per terminal, drawn with SwiftTerm. Every string and `can_*` flag arrives in the
// `TerminalPanelView`; this file only draws and sends intents. The view carries where a terminal's
// buffer stands (`epoch`, `endOffset`); the widget pulls the bytes it has not drawn with
// `AppHandle.terminalBytes` and feeds them in, and sends keystrokes (`terminalInput`) and its grid
// size (`resizeTerminal`) back. Only the focused terminal has a widget: a tab switch draws the new
// one from the newest lines of its buffer.
//
// The find bar (`TerminalFindBar`, plan 01a2445b) draws app-core's `TerminalSearchView` under the
// tabs, as the Dioxus one does: ⌘F in the terminal opens it, Return and ⇧Return step, Esc closes.
// The current match arrives as rows above the last row; the coordinator turns that into a SwiftTerm
// buffer row, selects the match (`setSelectionRange`) and scrolls it to the middle when it is out of
// view. A match older than the widget's own scrollback is counted but neither selected nor shown.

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
            if let search = panel.search, panel.terminal != nil {
                TerminalFindBar(search: search, send: model.send)
            }
            if let terminal = panel.terminal {
                TerminalBody(terminal: terminal, search: panel.search, model: model)
                if !terminal.running, let exit = terminal.exitLabel {
                    TerminalEndedBar(terminal: terminal, exit: exit, send: model.send)
                }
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
        // `OT_APP_SCRIPT=panel:<points>` (profiling): set the height as a drag of the divider does.
        .onReceive(NotificationCenter.default.publisher(for: ScriptSteps.panelHeight)) { note in
            if let points = (note.object as? String).flatMap(Double.init) { storedHeight = points }
        }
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
            Button { model.send(.openTerminalSearch) } label: {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(panel.search != nil ? Tokens.Colors.text : Tokens.Colors.textMuted)
            }
            .buttonStyle(.borderless)
            .disabled(!panel.canFind)
            .help("Find (\(panel.findShortcut))")
            .accessibilityLabel("Find")
            .accessibilityAddTraits(panel.search != nil ? .isSelected : [])
            // While it runs. A shell has no Stop (closing its tab stops it), and an ended action's
            // Restart is in the bar under its output (plan a80e5bd0).
            if let terminal = panel.terminal, terminal.running {
                if !terminal.isShell {
                    Button(terminal.stopping ? "Stopping…" : "Stop") {
                        model.send(.stopTerminal(terminalId: terminal.terminalId))
                    }
                    .disabled(!terminal.canStop)
                    .help(terminal.stopDisabledReason ?? "Stop the command")
                }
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

/// The find bar under the tabs: the field, the count, Match case, older and newer, and close. The
/// field keeps its own draft so typing never waits on a view; app-core debounces the search.
private struct TerminalFindBar: View {
    let search: TerminalSearchView
    let send: (Intent) -> Void
    @State private var draft: String
    @FocusState private var focused: Bool
    private let scale = OTScale()

    init(search: TerminalSearchView, send: @escaping (Intent) -> Void) {
        self.search = search
        self.send = send
        _draft = State(initialValue: search.query)
    }

    var body: some View {
        OTHStack(spacing: .xs) {
            TextField(search.placeholder, text: $draft)
                .textFieldStyle(.roundedBorder)
                .frame(width: scale(240))
                .focused($focused)
                .accessibilityLabel("Find in terminal")
                .onChange(of: draft) { _, query in send(.setTerminalSearchQuery(query: query)) }
                .onSubmit { send(.stepTerminalSearch(direction: .next)) }
                .onKeyPress(.return, phases: .down) { press in
                    guard press.modifiers.contains(.shift) else { return .ignored }
                    send(.stepTerminalSearch(direction: .previous))
                    return .handled
                }
                .onExitCommand { send(.closeTerminalSearch) }
            Text(search.error ?? search.countLabel)
                .monospacedDigit()
                .lineLimit(1)
                .foregroundStyle(search.error == nil ? Tokens.Colors.textMuted : Tokens.Colors.toneDanger)
                .frame(minWidth: scale(72), alignment: .leading)
            Toggle(isOn: Binding(
                get: { search.caseSensitive },
                set: { send(.setTerminalSearchCaseSensitive(caseSensitive: $0)) }
            )) { Text("Aa") }
                .toggleStyle(.button)
                .help(search.caseLabel)
                .accessibilityLabel(search.caseLabel)
            Button { send(.stepTerminalSearch(direction: .next)) } label: {
                Image(systemName: "chevron.up")
            }
            .buttonStyle(.borderless)
            .disabled(!search.canStep)
            .help(search.nextLabel)
            .accessibilityLabel(search.nextLabel)
            Button { send(.stepTerminalSearch(direction: .previous)) } label: {
                Image(systemName: "chevron.down")
            }
            .buttonStyle(.borderless)
            .disabled(!search.canStep)
            .help(search.previousLabel)
            .accessibilityLabel(search.previousLabel)
            OTSpacer(minLength: .sm)
            Button { send(.closeTerminalSearch) } label: {
                Image(systemName: "xmark")
            }
            .buttonStyle(.borderless)
            .help(search.closeLabel)
            .accessibilityLabel(search.closeLabel)
        }
        .controlSize(.small)
        .otFont(.caption)
        .otPadding(.vertical, .xs)
        .otPadding(.horizontal, .md)
        .overlay(alignment: .bottom) { Divider() }
        .accessibilityElement(children: .contain)
        // Every ⌘F puts the keyboard in the field.
        .onAppear { focused = true }
        .onChange(of: search.focusRequest) { _, _ in focused = true }
    }
}

private struct TerminalTabButton: View {
    let tab: TerminalTabView
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .xs) {
            Button { send(.focusTerminal(terminalId: tab.terminalId)) } label: {
                OTHStack(spacing: .sm) {
                    StatusDot(tone: tab.tone, active: tab.busy)
                    Text(tab.title).lineLimit(1)
                    if let program = tab.program {
                        Text(program)
                            .otFont(.caption, design: .monospaced)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .lineLimit(1)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(
                [tab.program, tab.subtitle, tab.statusLabel].compactMap { $0 }.joined(separator: " · ")
            )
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

/// The bar under an ended project action's output: how it ended, with Restart and Close (plan
/// a80e5bd0). A shell never shows it: its tab closes when it ends.
private struct TerminalEndedBar: View {
    let terminal: TerminalView
    let exit: String
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .sm) {
            Text(exit).fontWeight(.semibold).foregroundStyle(Tokens.Colors.text)
            OTSpacer(minLength: .sm)
            Button("Restart") { send(.restartTerminal(terminalId: terminal.terminalId)) }
                .disabled(!terminal.canRestart)
                .help(terminal.restartDisabledReason ?? "Run the command again")
            Button("Close") { send(.dismissTerminal(terminalId: terminal.terminalId)) }
                .disabled(terminal.stale)
        }
        .controlSize(.small)
        .otFont(.caption)
        .otPadding(.vertical, .xs)
        .otPadding(.horizontal, .md)
        .background(Tokens.Colors.surfaceRaised)
        .overlay(alignment: .top) { Divider() }
    }
}

/// The line under the widget: how the command stands and the command itself.
private struct TerminalStatusLine: View {
    let terminal: TerminalView

    var body: some View {
        OTHStack(spacing: .sm) {
            StatusDot(tone: terminal.tone, active: terminal.busy)
            Text(terminal.statusLabel).fontWeight(.semibold).foregroundStyle(Tokens.Colors.text)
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
    let search: TerminalSearchView?
    @ObservedObject var model: AppModel

    var body: some View {
        ZStack(alignment: .topTrailing) {
            // Keyed by the terminal, so a tab switch mounts a fresh widget.
            TerminalWidget(view: terminal, hit: search?.current, finding: search != nil, model: model)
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
    /// ⌘F while this view has the keyboard: open the find bar.
    var onFind: (() -> Void)?

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        watchChords()
        if focusWhenInWindow, let window {
            TerminalTiming.log("widget.in_window")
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

    // The line-editing chords come from app-core's one table (`terminalChord`), the one the Dioxus
    // terminal reads: ⌘← ⌘→ ⌘⌫ ⌥⌫ send readline bytes through the coordinator's `send`, ⌥← ⌥→ move
    // by word, ⌘↑ ⌘↓ scroll. SwiftTerm's `keyDown` and `performKeyEquivalent` are not open to
    // override, so a local key monitor sees the keys first, while this view has the keyboard. Every
    // other chord goes on as before, so ⌘C, ⌘V, ⌘K, ⌘W and ⌘J stay with the app.
    private var chordMonitor: Any?

    private func watchChords() {
        if let chordMonitor { NSEvent.removeMonitor(chordMonitor) }
        chordMonitor = nil
        guard window != nil else { return }
        chordMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            MainActor.assumeIsolated {
                guard let self, self.window?.firstResponder === self, self.runChord(event) else {
                    return event
                }
                return nil
            }
        }
    }

    deinit {
        if let chordMonitor { NSEvent.removeMonitor(chordMonitor) }
    }

    /// Whether `event` is a chord in the table, which it then performs.
    private func runChord(_ event: NSEvent) -> Bool {
        let held = event.modifierFlags.intersection([.command, .option, .control, .shift])
        // ⌘F (the F key, whatever the layout types) opens the find bar.
        if held == .command && event.keyCode == 3, let onFind {
            onFind()
            return true
        }
        guard held == .command || held == .option else { return false }
        let key: ChordKey
        switch event.keyCode {
        case 123: key = .left
        case 124: key = .right
        case 125: key = .down
        case 126: key = .up
        case 51: key = .backspace
        default: return false
        }
        guard let action = terminalChord(key: key, meta: held == .command, alt: held == .option)
        else { return false }
        switch action {
        case .send(let bytes): terminalDelegate?.send(source: self, data: [UInt8](bytes)[...])
        case .scrollToTop: scrollTo(row: 0)
        case .scrollToBottom: scrollTo(row: Int.max)
        }
        return true
    }
}

private struct TerminalWidget: NSViewRepresentable {
    let view: TerminalView
    /// The find bar's current match, and whether the bar is open.
    let hit: TerminalSearchHit?
    let finding: Bool
    let model: AppModel
    // Read so a light/dark switch or a change on Settings › Terminal re-runs `updateNSView`, which
    // re-themes the widget.
    @Environment(\.colorScheme) private var colorScheme
    @Environment(AppearanceStore.self) private var store

    func makeCoordinator() -> Coordinator { Coordinator(terminalId: view.terminalId, model: model) }

    func makeNSView(context: Context) -> OTTerminalView {
        TerminalTiming.log("widget.make")
        let widget = OTTerminalView(frame: .zero)
        widget.terminalDelegate = context.coordinator
        widget.onFind = { [model] in model.send(.openTerminalSearch) }
        context.coordinator.widget = widget
        context.coordinator.startPulling()
        // Option stays Option, so the keyboard layout composes its characters; ⌥← and ⌥→ are in
        // app-core's chord table (`OTTerminalView.runChord`) as in the Dioxus terminal.
        widget.optionAsMetaKey = false
        // Metal where the Mac has it; SwiftTerm keeps drawing with CoreGraphics when it throws.
        TerminalTiming.log("widget.metal_begin")
        try? widget.setUseMetal(true)
        TerminalTiming.log("widget.metal_done")
        theme(widget, context.coordinator)
        TerminalTiming.log("widget.made")
        return widget
    }

    func updateNSView(_ widget: OTTerminalView, context: Context) {
        TerminalTiming.log("update.begin")
        theme(widget, context.coordinator)
        TerminalTiming.log("update.themed")
        context.coordinator.update(view)
        context.coordinator.show(hit: hit, finding: finding)
    }

    static func dismantleNSView(_ widget: OTTerminalView, coordinator: Coordinator) {
        coordinator.stopPulling()
    }

    /// Applies app-core's resolved look (Settings › Terminal: font, size and theme, or the app's own
    /// tokens under "Follow app"), and only when it changed, since this runs on every redraw. The
    /// prefs and the scheme are compared first: resolving the look is a call into Rust.
    @MainActor
    private func theme(_ widget: OTTerminalView, _ coordinator: Coordinator) {
        let dark = colorScheme == .dark
        let prefs = store.prefs
        if let applied = coordinator.appliedFor, applied.prefs == prefs, applied.dark == dark { return }
        coordinator.appliedFor = (prefs, dark)
        let look = appearanceTerminalView(prefs: prefs, dark: dark)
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
        /// The prefs and scheme `look` was resolved for.
        var appliedFor: (prefs: AppearancePrefs, dark: Bool)?
        private var drawn: (epoch: UInt64, end: UInt64) = (0, 0)
        private var canInput = true
        /// The caret is hidden by us (`ESC [ ? 25 l`, written locally): the terminal takes no input.
        private var caretHidden = false
        /// Bytes were fed and the next frame SwiftTerm hands the delegate (`rangeChanged`) is their paint.
        private var awaitingPaint = false
        /// The bytes sent to the widget per call, so a full 8 MiB buffer is not one long stall.
        private static let chunk = 256 * 1024

        init(terminalId: String, model: AppModel) {
            self.terminalId = terminalId
            self.model = model
        }

        /// Listens for the app saying this terminal's buffer grew (plan a80e5bd0): output alone
        /// renders no view, so the bytes are pulled from here, on the main actor.
        func startPulling() {
            model.observeTerminalBytes(terminalId, owner: self) { [weak self] in self?.pull() }
        }

        /// The widget is going away: nothing is pulled for it after this.
        func stopPulling() {
            model.stopObservingTerminalBytes(terminalId, owner: self)
        }

        /// The buffer grew without a view: draw what is new.
        private func pull() {
            guard let widget else { return }
            TerminalTiming.log("ready.pulled")
            settleCaret(widget, fed: draw(widget))
        }

        /// Draws what the view says is new: the newest lines of the buffer after a new epoch (or on
        /// the first draw of a freshly mounted widget), else from the last offset drawn.
        func update(_ view: TerminalView) {
            canInput = view.canInput
            guard let widget else { return }
            settleCaret(widget, fed: draw(widget))
        }

        private func settleCaret(_ widget: OTTerminalView, fed: Bool) {
            // An ended or stopping terminal shows no caret (plan a80e5bd0). New bytes or a reset
            // can show it again, so it is hidden once more after them.
            if !canInput {
                if !caretHidden || fed { widget.feed(text: "\u{1b}[?25l") }
                caretHidden = true
            } else if caretHidden {
                widget.feed(text: "\u{1b}[?25h")
                caretHidden = false
            }
        }

        /// Feeds the bytes not drawn yet; whether there were any.
        private func draw(_ widget: OTTerminalView) -> Bool {
            guard let bytes = model.terminalBytes(
                terminalId: terminalId, epoch: drawn.epoch, from: drawn.end)
            else { return false }
            if bytes.epoch == drawn.epoch && bytes.end == drawn.end && !bytes.reset { return false }
            TerminalTiming.log("bytes.read", bytes.bytes.count)
            if bytes.reset { widget.resetToInitialState() }
            let data = [UInt8](bytes.bytes)
            var start = 0
            while start < data.count {
                let end = min(start + Self.chunk, data.count)
                widget.feed(byteArray: data[start..<end])
                start = end
            }
            drawn = (bytes.epoch, bytes.end)
            TerminalTiming.log("fed", data.count)
            awaitingPaint = TerminalTiming.on
            return true
        }

        /// The `seq` of the match selected last, so a redraw does not select it again.
        private var shownSeq: UInt64?
        private var wasFinding = false

        /// The find bar's current match: selected and scrolled to when it is new (a new `seq`);
        /// the selection goes when the match does. Closing the bar gives the keyboard back.
        func show(hit: TerminalSearchHit?, finding: Bool) {
            guard let widget else { return }
            if let hit {
                if hit.seq != shownSeq {
                    shownSeq = hit.seq
                    select(widget, hit)
                }
            } else if shownSeq != nil {
                shownSeq = nil
                widget.selectNone()
            }
            if wasFinding && !finding { widget.window?.makeFirstResponder(widget) }
            wasFinding = finding
        }

        /// Rows count up from the last row, which is the daemon's last screen row too. SwiftTerm
        /// does not say how many rows it holds, so the view goes to the bottom to read it (the top
        /// row there is the history's length), then back to where it was or to the match.
        private func select(_ widget: OTTerminalView, _ hit: TerminalSearchHit) {
            let top = widget.terminalStateSnapshot().viewportRow
            widget.scrollTo(row: Int.max, notifyAccessibility: false)
            let bottom = widget.terminalStateSnapshot()
            let rows = bottom.dimensions.rows
            let last = bottom.viewportRow + rows - 1
            let row = last - Int(hit.rowsFromBottom)
            guard rows > 0, row >= 0 else {
                // Older than this widget's scrollback: counted, not shown.
                widget.selectNone()
                widget.scrollTo(row: top, notifyAccessibility: false)
                return
            }
            let endRow = last - Int(hit.endRowsFromBottom)
            widget.setSelectionRange(
                start: SwiftTerm.Position(col: Int(hit.startCol), row: row),
                end: SwiftTerm.Position(col: Int(hit.endCol) + 1, row: endRow))
            if row >= top && endRow < top + rows {
                widget.scrollTo(row: top)
            } else {
                widget.scrollTo(row: max(0, row - rows / 2))
            }
        }

        func sizeChanged(source: SwiftTerm.TerminalView, newCols: Int, newRows: Int) {
            guard newCols > 0, newRows > 0 else { return }
            model.send(.resizeTerminal(
                terminalId: terminalId, rows: UInt16(clamping: newRows), cols: UInt16(clamping: newCols)))
        }

        func send(source: SwiftTerm.TerminalView, data: ArraySlice<UInt8>) {
            guard canInput else { return }
            TerminalTiming.log("keydown", data.count)
            model.send(.terminalInput(terminalId: terminalId, data: Data(data)))
            TerminalTiming.log("input.sent", data.count)
        }

        func setTerminalTitle(source: SwiftTerm.TerminalView, title: String) {}
        func hostCurrentDirectoryUpdate(source: SwiftTerm.TerminalView, directory: String?) {}
        func scrolled(source: SwiftTerm.TerminalView, position: Double) {}
        func rangeChanged(source: SwiftTerm.TerminalView, startY: Int, endY: Int) {
            if awaitingPaint {
                awaitingPaint = false
                TerminalTiming.log("painted")
            }
        }
        func requestOpenLink(source: SwiftTerm.TerminalView, request: TerminalLinkRequest) {}
    }
}

/// The toolbar button that shows or hides the panel, with the number of terminals with something running.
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
