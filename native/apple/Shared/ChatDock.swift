// The chat dock on the plan and task screens (OT plan 43854e09): the plan's own conversation docked
// under the main column. Collapsed it is one row (subject chip, the composer's field, Send, expand);
// expanded it adds a header and the thread above the full composer, in the column on a wide window and
// in a sheet on a compact width. The views draw `DockView` and send its intents; the composer and the
// thread are the Chats tab's own (ChatComposer, ChatThread), so the pickers and turns behave the same.

import SwiftUI

extension View {
    /// Docks the chat under this view's column. `focused` mirrors whether the dock's text field has
    /// focus, so the screen can stand its ← / → / Esc shortcuts down while the user types.
    func chatDock(_ dock: DockView, focused: Binding<Bool>, send: @escaping (Intent) -> Void) -> some View {
        modifier(ChatDockModifier(dock: dock, focused: focused, send: send))
    }
}

private struct ChatDockModifier: ViewModifier {
    let dock: DockView
    @Binding var focused: Bool
    let send: (Intent) -> Void
    @State private var columnHeight: CGFloat = 0
    private let scale = OTScale()

    func body(content: Content) -> some View {
        content
            .safeAreaInset(edge: .bottom, spacing: 0) {
                ChatDock(
                    dock: dock, focused: $focused, send: send,
                    threadHeight: columnHeight > 0 ? columnHeight / 2 : scale(240))
            }
            // Measured after the inset, so it is the whole column, not what the inset leaves.
            .background(
                GeometryReader { proxy in
                    Color.clear
                        .onAppear { columnHeight = proxy.size.height }
                        .onChange(of: proxy.size.height) { _, new in columnHeight = new }
                }
            )
    }
}

private struct ChatDock: View {
    let dock: DockView
    @Binding var focused: Bool
    let send: (Intent) -> Void
    /// The thread's height when expanded: about half the main column.
    let threadHeight: CGFloat

    @Environment(\.horizontalSizeClass) private var sizeClass
    private var compact: Bool { sizeClass == .compact }

    var body: some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            Group {
                // Toasts clear the composer, never the whole expanded dock, which can fill the column.
                if dock.expanded && !compact { expandedBody } else { collapsedRow.reportsToastInset("dock") }
            }
            .frame(minWidth: 0, maxWidth: .infinity)
        }
        .frame(minWidth: 0, maxWidth: .infinity)
        .background(Tokens.Colors.surface)
        .background { escapeShortcut }
        // The sheet's binding sets the value it is given; a toggle here would write back after a
        // dismissal and reopen it (see Inspector.swift).
        .sheet(isPresented: compact ? sheetBinding : .constant(false)) { sheetBody }
    }

    private var sheetBinding: Binding<Bool> {
        Binding(get: { dock.expanded }, set: { send(.setChatDockExpanded(expanded: $0)) })
    }

    /// Esc collapses the dock while its field has focus. A hidden button, as the task screen's own
    /// shortcuts are, because a button's shortcut fires even with a text field focused; the screen
    /// disables its Esc "Back to the plan" while `focused`, so this is the one that fires.
    private var escapeShortcut: some View {
        Button("Collapse chat") { send(.setChatDockExpanded(expanded: false)) }
            .keyboardShortcut(.escape, modifiers: [])
            .disabled(!focused)
            .opacity(0)
            .frame(width: 0, height: 0)
            .accessibilityHidden(true)
    }

    // MARK: Collapsed

    private var collapsedRow: some View {
        OTHStack(spacing: .sm) {
            DockChip(dock: dock, send: send)
            if let thread = dock.thread {
                ChatComposer(
                    composer: thread.composer, send: send, focusRequest: thread.focusComposer,
                    dock: .row, fieldFocus: $focused
                )
                .id(thread.chatId ?? "new")
            } else {
                status
                OTSpacer(minLength: .sm)
            }
            Button { send(.toggleChatDock) } label: {
                Image(systemName: "chevron.up").otFont(.body, weight: .semibold)
            }
            .buttonStyle(.borderless)
            .foregroundStyle(Tokens.Colors.textMuted)
            .help("Expand the chat")
            .accessibilityLabel("Expand the chat")
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
    }

    /// The row's middle while there is no thread: the lookup in progress or why it failed.
    @ViewBuilder
    private var status: some View {
        if let error = dock.error {
            Text(error).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(2)
        } else if dock.finding {
            Text("Finding the plan's chat…")
                .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
        }
    }

    // MARK: Expanded

    private var expandedBody: some View {
        OTVStack(spacing: .sm) { expandedContent(thread: threadHeight) }
            .otPadding(.top, .sm)
    }

    private var sheetBody: some View {
        OTVStack(spacing: .sm) { expandedContent(thread: nil) }
            .otPadding(.top, .sm)
            .background(Tokens.Colors.surface)
            .presentationDetents([.medium, .large])
    }

    /// The header, the thread and the full composer. `thread` is the thread's fixed height in the
    /// column; nil lets it fill a sheet.
    @ViewBuilder
    private func expandedContent(thread height: CGFloat?) -> some View {
        header
        if let thread = dock.thread {
            Group {
                if let height { ChatThread(view: thread, send: send, composerFocused: focused).frame(height: height) }
                else { ChatThread(view: thread, send: send, composerFocused: focused) }
            }
            if thread.phase != .idle || thread.canStop {
                PhaseStrip(view: thread, send: send, escapeStops: false)
            }
            Divider().overlay(Tokens.Colors.border)
            ChatComposer(
                composer: thread.composer, send: send, focusRequest: thread.focusComposer,
                dock: .full, fieldFocus: $focused
            )
            .id(thread.chatId ?? "new")
            .modifier(ToastInsetIf(id: "dock", enabled: height != nil))
        } else {
            status.otPadding(.horizontal, .md).otPadding(.bottom, .md)
            if height == nil { OTSpacer(minLength: .lg) }
        }
    }

    private var header: some View {
        OTHStack(spacing: .sm) {
            DockChip(dock: dock, send: send)
            OTSpacer(minLength: .sm)
            if dock.chatId != nil {
                Button { send(.openDockChat) } label: {
                    Label("Open in Chats", systemImage: "arrow.up.right.square").otFont(.caption)
                }
                .buttonStyle(.borderless)
                .help("Open this conversation on the Chats tab")
            }
            Button { send(.setChatDockExpanded(expanded: false)) } label: {
                Image(systemName: "chevron.down").otFont(.body, weight: .semibold)
            }
            .buttonStyle(.borderless)
            .foregroundStyle(Tokens.Colors.textMuted)
            .help("Collapse the chat")
            .accessibilityLabel("Collapse the chat")
        }
        .otPadding(.horizontal, .md)
    }
}

/// The subject chip: "Plan" / "Task 3" with a clear button, or a muted dashed "No subject" once cleared.
private struct DockChip: View {
    let dock: DockView
    let send: (Intent) -> Void

    var body: some View {
        if dock.hasSubject {
            OTHStack(spacing: .xs) {
                Text(dock.subjectLabel).otFont(.caption, weight: .medium).foregroundStyle(Tokens.Colors.text)
                Button { send(.clearDockSubject) } label: {
                    Image(systemName: "xmark").otFont(.caption, weight: .semibold)
                }
                .buttonStyle(.plain)
                .foregroundStyle(Tokens.Colors.textMuted)
                .help("Chat without this subject")
                .accessibilityLabel("Clear the subject")
            }
            .otPadding(.vertical, .xxs)
            .otPadding(.horizontal, .sm)
            .background(Tokens.Colors.surfaceRaised, in: Capsule())
            .overlay(Capsule().stroke(Tokens.Colors.border))
            .fixedSize()
        } else {
            Text("No subject")
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
                .otPadding(.vertical, .xxs)
                .otPadding(.horizontal, .sm)
                .overlay(Capsule().stroke(Tokens.Colors.border, style: StrokeStyle(lineWidth: 1, dash: [3])))
                .fixedSize()
        }
    }
}
