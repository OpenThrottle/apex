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

    @State private var renamingId: String?

    var body: some View {
        VStack(spacing: 0) {
            #if os(macOS)
            newChatBar
            #endif
            if let banner = view.banner {
                Banner(text: banner, tone: .warning)
                    .padding([.horizontal, .bottom], Tokens.Space.md)
            }
            content
        }
        .overlay(alignment: .bottom) {
            if let undo = view.undo {
                UndoToast(undo: undo, send: send)
                    .padding(Tokens.Space.md)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
        }
        .animation(.easeInOut(duration: 0.2), value: view.undo)
        #if os(iOS)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button { send(.openChat(chatId: nil)) } label: {
                    Label("New Chat", systemImage: "square.and.pencil")
                }
                .disabled(!view.canWrite)
            }
        }
        #endif
    }

    #if os(macOS)
    private var newChatBar: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.xs) {
            Button { send(.selectChat(chatId: nil)) } label: {
                Label("New Chat", systemImage: "square.and.pencil")
                    .otFont(.body, weight: .medium)
                    .frame(maxWidth: .infinity)
            }
            .controlSize(.large)
            .disabled(!view.canWrite)
            .help(view.writeDisabledReason ?? "Start a new chat")
            if !view.canWrite, let reason = view.writeDisabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .padding(Tokens.Space.md)
    }
    #endif

    @ViewBuilder
    private var content: some View {
        if view.sections.isEmpty {
            if view.loading {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                EmptyState(icon: "bubble.left.and.bubble.right", text: view.emptyMessage ?? "No chats yet.")
                    .frame(maxHeight: .infinity)
            }
        } else {
            list
        }
    }

    private var list: some View {
        #if os(macOS)
        List(selection: Binding<String?>(
            get: { view.selectedId },
            set: { if let id = $0, id != view.selectedId { send(.selectChat(chatId: id)) } }
        )) { sections }
        .listStyle(.sidebar)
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
                        row: row, send: send, wide: wide, renaming: renameBinding(row.id)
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

    private func renameBinding(_ id: String) -> Binding<Bool> {
        Binding(get: { renamingId == id }, set: { renamingId = $0 ? id : nil })
    }
}

private struct ChatRow: View {
    let row: ChatRowView
    let send: (Intent) -> Void
    let wide: Bool
    @Binding var renaming: Bool

    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        #if os(macOS)
        label
            .contextMenu { menu }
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
        HStack(alignment: .firstTextBaseline, spacing: Tokens.Space.sm) {
            if renaming {
                TextField("Title", text: $draft)
                    .textFieldStyle(.roundedBorder)
                    .otFont(.body)
                    .focused($focused)
                    .onSubmit(commit)
                    #if os(macOS)
                    .onExitCommand { renaming = false }
                    #endif
                    .onAppear { draft = row.title; focused = true }
                    .onChange(of: focused) { _, now in if !now && renaming { commit() } }
            } else {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: Tokens.Space.xs + 2) {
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
                    }
                    HStack(spacing: Tokens.Space.xs + 2) {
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
        .padding(.vertical, 2)
        .contentShape(Rectangle())
        .accessibilityElement(children: renaming ? .contain : .combine)
    }

    private func commit() {
        let title = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        renaming = false
        if !title.isEmpty, title != row.title { send(.renameChat(chatId: row.id, title: title)) }
    }

    @ViewBuilder
    private var menu: some View {
        Button("Rename") { renaming = true }
            .disabled(!row.canRename)
        Button(row.pinned ? "Unpin" : "Pin") { send(.pinChat(chatId: row.id, pinned: !row.pinned)) }
            .disabled(!row.canPin)
        Divider()
        Button("Delete", role: .destructive) { send(.deleteChat(chatId: row.id)) }
            .disabled(!row.canDelete)
    }
}

/// The five-second bar after a delete: what happened, and a way back. The model owns the clock.
private struct UndoToast: View {
    let undo: UndoView
    let send: (Intent) -> Void

    var body: some View {
        HStack(spacing: Tokens.Space.md) {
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
        .padding(.vertical, Tokens.Space.sm + 2)
        .padding(.horizontal, Tokens.Space.md)
        .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.border))
        .shadow(color: .black.opacity(0.12), radius: 8, y: 2)
    }
}
