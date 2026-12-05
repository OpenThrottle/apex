// The ⌘K commander (plan e563d222), drawn over the current screen while `AppView.commander` is set. It
// renders the view and sends intents; ranking, selection, wrapping and enabling all live in
// app-core. The query box keeps a local copy of the text so typing does not wait on the round trip.

import SwiftUI

/// The overlay, shown over `content` while the commander is open.
extension EnvironmentValues {
    /// The commander is over the screen: a screen's own plain-key shortcuts stand down so its
    /// search field keeps the arrows and Esc.
    @Entry var otCommanderOpen = false
}

struct CommanderHost<Content: View>: View {
    let commander: CommanderView?
    let send: (Intent) -> Void
    @ViewBuilder var content: Content
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif

    private var compact: Bool {
        #if os(iOS)
        sizeClass == .compact
        #else
        false
        #endif
    }

    var body: some View {
        content
            .environment(\.otCommanderOpen, commander != nil)
            .overlay {
                if let commander {
                    CommanderOverlay(view: commander, send: send, compact: compact)
                        .transition(.opacity)
                }
            }
    }
}

struct CommanderOverlay: View {
    let view: CommanderView
    let send: (Intent) -> Void
    let compact: Bool

    @State private var text: String
    @FocusState private var focused: Bool
    private let scale = OTScale()

    init(view: CommanderView, send: @escaping (Intent) -> Void, compact: Bool) {
        self.view = view
        self.send = send
        self.compact = compact
        _text = State(initialValue: view.query)
    }

    private var rows: [CommanderRowView] { view.groups.flatMap(\.rows) }

    var body: some View {
        ZStack(alignment: .top) {
            if !compact {
                Color.black.opacity(0.28)
                    .ignoresSafeArea()
                    .contentShape(Rectangle())
                    .onTapGesture { send(.closeCommander) }
                    .accessibilityHidden(true)
            }
            panel
                .frame(maxWidth: compact ? .infinity : scale(640), maxHeight: compact ? .infinity : scale(460))
                .background(
                    compact ? AnyShapeStyle(Tokens.Colors.surface) : AnyShapeStyle(.regularMaterial),
                    in: RoundedRectangle(cornerRadius: compact ? 0 : Tokens.Radius.md * 1.5)
                )
                .overlay {
                    if !compact {
                        RoundedRectangle(cornerRadius: Tokens.Radius.md * 1.5).stroke(Tokens.Colors.border)
                    }
                }
                .shadow(color: .black.opacity(compact ? 0 : 0.25), radius: 24, y: 10)
                .otPadding(.top, points: compact ? 0 : 90)
                .otPadding(.horizontal, points: compact ? 0 : Tokens.Space.lg)
        }
        // Setting focus in the same pass as the overlay appears is dropped on iOS; a turn of the
        // main queue later it sticks.
        .onAppear { DispatchQueue.main.async { focused = true } }
        #if os(macOS)
        .onExitCommand { send(.closeCommander) }
        #endif
        .accessibilityAddTraits(.isModal)
    }

    private var panel: some View {
        VStack(spacing: 0) {
            queryField
            Divider()
            results
            footer
        }
    }

    private var queryField: some View {
        OTHStack(spacing: .sm) {
            Image(systemName: "magnifyingglass").foregroundStyle(Tokens.Colors.textMuted)
            TextField("Search plans, tasks and commands", text: $text)
                .textFieldStyle(.plain)
                .otFont(.headline, weight: .regular)
                .focused($focused)
                #if os(iOS)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                #endif
                .onChange(of: text) { _, new in
                    if new != view.query { send(.setCommanderQuery(query: new)) }
                }
                .onSubmit { send(.activateCommanderSelection) }
                .onKeyPress(.upArrow) { send(.moveCommanderSelection(delta: -1)); return .handled }
                .onKeyPress(.downArrow) { send(.moveCommanderSelection(delta: 1)); return .handled }
                .onKeyPress(.escape) { send(.closeCommander); return .handled }
                .onKeyPress(phases: [.down, .repeat]) { press in handle(press) }
            if view.idLookupPending || view.searchPending {
                ProgressView().controlSize(.small)
            }
            if compact {
                Button("Cancel") { send(.closeCommander) }
                    .otFont(.body)
                    .buttonStyle(.plain)
                    .foregroundStyle(OTTheme.toneActive)
            }
        }
        .otPadding(.md)
    }

    /// ⌃N / ⌃P move the selection; ⌘1–9 activate the Nth row overall.
    private func handle(_ press: KeyPress) -> KeyPress.Result {
        if press.modifiers == .control {
            switch press.characters.lowercased() {
            case "n", "\u{0E}": send(.moveCommanderSelection(delta: 1)); return .handled
            case "p", "\u{10}": send(.moveCommanderSelection(delta: -1)); return .handled
            default: break
            }
        }
        if press.modifiers == .command, let digit = Int(press.characters), (1...9).contains(digit) {
            if digit <= rows.count { send(.activateCommanderRow(rowId: rows[digit - 1].id)) }
            return .handled
        }
        return .ignored
    }

    private var results: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(view.groups, id: \.title) { group in
                        Text(group.title)
                            .otFont(.caption, weight: .semibold)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .otPadding(.horizontal, .md)
                            .otPadding(.top, .md)
                            .otPadding(.bottom, .xs)
                        ForEach(group.rows, id: \.id) { row in
                            CommanderRow(row: row, selected: row.id == view.selected) {
                                send(.activateCommanderRow(rowId: row.id))
                            }
                            .id(row.id)
                        }
                    }
                }
                .otPadding(.horizontal, .xs)
                .otPadding(.bottom, .sm)
            }
            .onChange(of: view.selected) { _, selected in
                if let selected { proxy.scrollTo(selected, anchor: nil) }
            }
        }
        .frame(maxHeight: .infinity)
    }

    @ViewBuilder private var footer: some View {
        if view.searchModeNote != nil || view.stale {
            OTVStack(alignment: .leading, spacing: .xxs) {
                if let note = view.searchModeNote { Text(note) }
                if let model = view.modelDownload { ModelDownloadNotice(view: model, send: send) }
                if view.stale { Text("OpenThrottle is not connected. Commands still work; lookups are skipped.") }
            }
            .otFont(.caption)
            .foregroundStyle(Tokens.Colors.textMuted)
            .frame(maxWidth: .infinity, alignment: .leading)
            .otPadding(.md)
            .overlay(alignment: .top) { Divider() }
        }
    }
}

private struct CommanderRow: View {
    let row: CommanderRowView
    let selected: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            OTHStack(spacing: .md) {
                Image(systemName: row.kind.symbol)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .frame(width: 20)
                OTVStack(alignment: .leading, spacing: .xxs) {
                    Text(highlighted(row.title, row.titleHighlights, base: Tokens.Colors.text))
                        .otFont(.body)
                    if let idText = row.idText {
                        Text(highlighted(
                            idText, row.idHighlight.map { [$0] } ?? [], base: Tokens.Colors.textMuted
                        ))
                        .otFont(.mono, design: .monospaced)
                    }
                    if let line = row.enabled ? row.subtitle : (row.disabledReason ?? row.subtitle) {
                        Text(line).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                OTSpacer(minLength: .sm)
                if let status = row.status {
                    SoftPill(text: status, tone: row.statusTone ?? .neutral)
                }
                if let hint = row.shortcutHint {
                    Text(hint).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                selected ? OTTheme.toneActive.opacity(0.16) : Color.clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
            .contentShape(Rectangle())
            .opacity(row.enabled ? 1 : 0.5)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

extension CommanderRowKind {
    fileprivate var symbol: String {
        switch self {
        case .command: "command"
        case .plan: "list.bullet.rectangle"
        case .task: "checklist"
        case .note: "note.text"
        case .chat: "bubble.left"
        case .searchFallback: "magnifyingglass"
        }
    }
}

/// `text` with the half-open ranges emphasised. Ranges count Unicode scalars (Rust `char`s), not
/// Swift `Character`s, and are clamped to the text.
func highlighted(_ text: String, _ ranges: [HighlightRange], base: Color) -> AttributedString {
    let scalars = Array(text.unicodeScalars)
    var marks = [Bool](repeating: false, count: scalars.count)
    for range in ranges {
        let lower = min(Int(range.start), scalars.count)
        let upper = min(Int(range.end), scalars.count)
        if lower < upper { for i in lower..<upper { marks[i] = true } }
    }
    var result = AttributedString()
    var i = 0
    while i < scalars.count {
        var j = i
        while j < scalars.count, marks[j] == marks[i] { j += 1 }
        var piece = AttributedString(String(String.UnicodeScalarView(scalars[i..<j])))
        if marks[i] {
            piece.foregroundColor = OTTheme.toneActive
            piece.inlinePresentationIntent = .stronglyEmphasized
        } else {
            piece.foregroundColor = base
        }
        result.append(piece)
        i = j
    }
    return result
}
