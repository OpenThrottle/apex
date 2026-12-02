// The chats list (ADR-24): sections, rows with a running indicator and pinned state, rename, pin,
// delete with an undo toast, and a "Load more" footer. On macOS it is the middle column beside the
// conversation (SelectChat); on iOS it is a screen of its own and a row pushes the conversation
// (OpenChat). Every decision (what can be renamed, when to undo) comes from the model.

import SwiftUI

struct ChatListScreen: View {
    let view: ChatListView
    let send: (Intent) -> Void
    /// Wide layout: rows select a conversation beside the list instead of pushing it.
    var wide = false

    var body: some View {
        VStack(spacing: 0) {
            #if os(macOS)
            newChatBar
            #endif
            if let banner = view.banner {
                Banner(text: banner, tone: .warning)
                    .otPadding([.horizontal, .bottom], .md)
            }
            if view.archived { archivedHeader }
            content
        }
        .overlay(alignment: .bottom) {
            if let undo = view.undo {
                UndoToast(undo: undo, send: send)
                    .otPadding(.md)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
        }
        .animation(.easeInOut(duration: 0.2), value: view.undo)
        #if os(iOS)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button { send(.openChat(chatId: nil)) } label: {
                    Label("New Thread", systemImage: "square.and.pencil")
                }
                .disabled(!view.canWrite)
            }
        }
        #endif
    }

    private var archivedHeader: some View {
        OTHStack(spacing: .sm) {
            Button { send(.toggleArchivedChats) } label: {
                Label("Back", systemImage: "chevron.left").labelStyle(.iconOnly)
            }
            .buttonStyle(.borderless)
            .help("Back to threads")
            Text("Archived")
                .otFont(.body, weight: .semibold)
                .foregroundStyle(Tokens.Colors.text)
            Spacer(minLength: 0)
        }
        .otPadding(.horizontal, .md)
        .otPadding(.vertical, .sm)
    }

    #if os(macOS)
    private var newChatBar: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Button { send(.selectChat(chatId: nil)) } label: {
                Label("New Thread", systemImage: "square.and.pencil")
                    .otFont(.body, weight: .medium)
                    .frame(maxWidth: .infinity)
            }
            .controlSize(.large)
            .disabled(!view.canWrite)
            .help(view.writeDisabledReason ?? "Start a new thread")
            if !view.canWrite, let reason = view.writeDisabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .otPadding(.md)
    }
    #endif

    @ViewBuilder
    private var content: some View {
        if view.sections.isEmpty {
            if view.loading {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                EmptyState(icon: "bubble.left.and.bubble.right", text: view.emptyMessage ?? "No threads yet.")
                    .frame(maxHeight: .infinity)
            }
        } else {
            list
        }
        if !view.archived {
            Button { send(.toggleArchivedChats) } label: {
                Label("Archived", systemImage: "archivebox")
                    .otFont(.body)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(.borderless)
            .foregroundStyle(Tokens.Colors.textMuted)
            .otPadding(.md)
        }
    }

    private var list: some View {
        #if os(macOS)
        List(selection: Binding<String?>(
            get: { view.selectedId },
            set: { if let id = $0, id != view.selectedId { send(.selectChat(chatId: id)) } }
        )) { sections }
        .listStyle(.sidebar)
        .focusable()
        .onKeyPress(phases: .down) { press in
            // Only a bare letter, and never while a row's rename field is open. The composer and
            // search fields are outside this list, so they never reach here.
            guard view.renamingId == nil, press.modifiers.isEmpty,
                  press.characters.count == 1, press.characters.first?.isLetter == true
            else { return .ignored }
            send(.chatShortcut(key: press.characters))
            return .handled
        }
        #else
        List { sections }
        .listStyle(.plain)
        .refreshable { send(.refresh) }
        #endif
    }

    @ViewBuilder
    private var sections: some View {
        ForEach(view.sections, id: \.title) { section in
            Section {
                ForEach(section.rows, id: \.id) { row in
                    ChatRow(
                        row: row, send: send, wide: wide, renaming: view.renamingId == row.id
                    )
                    .tag(row.id)
                }
            } header: {
                Text(section.title)
                    .otFont(.caption, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        if view.loadingMore {
            ProgressView().frame(maxWidth: .infinity).listRowSeparator(.hidden)
        } else if view.hasMore {
            Button("Load more") { send(.loadMoreChats) }
                .otFont(.body)
                .buttonStyle(.borderless)
                .frame(maxWidth: .infinity)
                .disabled(!view.canLoadMore)
                .listRowSeparator(.hidden)
        }
    }

}

private struct ChatRow: View {
    let row: ChatRowView
    let send: (Intent) -> Void
    let wide: Bool
    let renaming: Bool

    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        #if os(macOS)
        label
            .contextMenu { menu }
            .overlay(alignment: .trailing) { moreButton }
            .onHover { hovering = $0 }
        #else
        Button { send(wide ? .selectChat(chatId: row.id) : .openChat(chatId: row.id)) } label: { label }
            .buttonStyle(.plain)
            .contextMenu { menu }
            .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                Button(role: .destructive) { send(.deleteChat(chatId: row.id)) } label: {
                    Label("Delete", systemImage: "trash")
                }
                .disabled(!row.canDelete)
            }
            .swipeActions(edge: .leading) {
                Button { send(.pinChat(chatId: row.id, pinned: !row.pinned)) } label: {
                    Label(row.pinned ? "Unpin" : "Pin", systemImage: row.pinned ? "pin.slash" : "pin")
                }
                .disabled(!row.canPin)
                .tint(Tokens.Colors.toneWarning)
            }
        #endif
    }

    private var label: some View {
        OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
            if renaming {
                TextField("Title", text: $draft)
                    .textFieldStyle(.roundedBorder)
                    .otFont(.body)
                    .focused($focused)
                    .onSubmit(commit)
                    #if os(macOS)
                    .onExitCommand { send(.cancelRenameChat) }
                    #endif
                    .onAppear { draft = row.title; focused = true }
                    .onChange(of: focused) { _, now in if !now && renaming { commit() } }
            } else {
                OTVStack(alignment: .leading, spacing: .xxs) {
                    OTHStack(spacing: .sm) {
                        if row.pinned {
                            Image(systemName: "pin.fill")
                                .font(.system(size: 9))
                                .foregroundStyle(Tokens.Colors.textMuted)
                                .accessibilityLabel("Pinned")
                        }
                        Text(row.title)
                            .otFont(.body, weight: .medium)
                            .foregroundStyle(Tokens.Colors.text)
                            .lineLimit(1)
                        if row.unread {
                            Circle()
                                .fill(Tokens.Colors.toneActive)
                                .frame(width: 7, height: 7)
                                .accessibilityLabel("Unread")
                        }
                    }
                    OTHStack(spacing: .sm) {
                        if row.running {
                            StatusDot(tone: .active, active: true)
                                .scaleEffect(0.75)
                                .accessibilityLabel("Running")
                            Text("Running")
                                .otFont(.caption)
                                .foregroundStyle(Tokens.Colors.toneActive)
                            Text("·").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        // Clamp to now: a row stamped a moment ahead (clock skew, a turn that just
                        // started) would otherwise read "in 0 sec.".
                        if row.scheduled {
                            Image(systemName: "clock.arrow.circlepath")
                                .font(.system(size: 9))
                                .foregroundStyle(Tokens.Colors.textMuted)
                                .accessibilityHidden(true)
                            Text(row.scheduleName.map { "Scheduled · \($0)" } ?? "Scheduled")
                                .otFont(.caption)
                                .foregroundStyle(Tokens.Colors.textMuted)
                                .lineLimit(1)
                            Text("·").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        Text(
                            min(Date(timeIntervalSince1970: TimeInterval(row.updatedAtMs) / 1000), .now),
                            format: .relative(presentation: .named, unitsStyle: .abbreviated)
                        )
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                Spacer(minLength: 0)
            }
        }
        .otPadding(.vertical, .xxs)
        .contentShape(Rectangle())
        .accessibilityElement(children: renaming ? .contain : .combine)
    }

    private func commit() {
        let title = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        if !title.isEmpty, title != row.title {
            send(.renameChat(chatId: row.id, title: title))
        } else {
            send(.cancelRenameChat)
        }
    }

    @ViewBuilder
    private var menu: some View {
        ForEach(row.actions, id: \.id) { action in
            if action.destructive { Divider() }
            Button(role: action.destructive ? .destructive : nil) {
                send(.chatRowAction(chatId: row.id, action: action.id))
            } label: {
                // The letter is shown, not bound: a modifier-less key equivalent on a pull-down
                // menu can fire from anywhere in the window, composer included. The list's
                // onKeyPress handler is the only place a shortcut runs.
                Text(action.label) + Text("   \(action.shortcut)").foregroundStyle(.secondary)
            }
            .disabled(!action.enabled)
        }
        if !row.copyActions.isEmpty {
            Divider()
            ForEach(row.copyActions, id: \.label) { action in
                Button(action.label) { copyToPasteboard(action.text) }
            }
        }
    }

    #if os(macOS)
    /// The "..." button: on hover or selection, the same menu as right-click.
    @State private var hovering = false

    @ViewBuilder
    private var moreButton: some View {
        if !renaming, hovering || row.selected {
            MoreButton { menu }
        }
    }
    #endif
}

#if os(macOS)
/// A row's "..." menu. Muted at rest; under the pointer it turns full contrast on a chip of its
/// own, the text colour mixed in, so it reads on a plain, hovered or selected row alike.
private struct MoreButton<Items: View>: View {
    @ViewBuilder let items: () -> Items
    @State private var hovering = false

    var body: some View {
        Menu { items() } label: {
            Image(systemName: "ellipsis")
                .otFont(.body, weight: .semibold)
                .foregroundStyle(hovering ? Tokens.Colors.text : Tokens.Colors.textMuted)
                .frame(width: 24, height: 24)
                .background(
                    hovering ? Tokens.Colors.text.opacity(0.16) : .clear,
                    in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
                )
                .contentShape(Rectangle())
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize()
        .onHover { hovering = $0 }
        .help("Thread actions")
        .accessibilityLabel("Thread actions")
    }
}
#endif

/// The five-second bar after a delete, archive or unarchive: what happened, and a way back. The model owns the clock.
private struct UndoToast: View {
    let undo: UndoView
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .md) {
            Text(undo.message)
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.text)
                .lineLimit(2)
            Spacer(minLength: 0)
            if undo.restoring {
                ProgressView().controlSize(.small)
            } else {
                Button("Undo") { send(.undoDeleteChat) }
                    .otFont(.body, weight: .semibold)
                    .buttonStyle(.borderless)
                    .foregroundStyle(Tokens.Colors.toneActive)
            }
        }
        .otPadding(.vertical, .md)
        .otPadding(.horizontal, .md)
        .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.border))
        .shadow(color: .black.opacity(0.12), radius: 8, y: 2)
    }
}

/// Put text on the system pasteboard.
func copyToPasteboard(_ text: String) {
    #if os(macOS)
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(text, forType: .string)
    #else
    UIPasteboard.general.string = text
    #endif
}
