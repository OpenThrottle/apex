// The chats list (ADR-24): sections, rows with a running indicator and pinned state, rename, pin,
// delete with an undo toast, and a "Load more" footer. On macOS it is the middle column beside the
// conversation (SelectChat); on iOS it is a screen of its own and a row pushes the conversation
// (OpenChat). Every decision (what can be renamed, when to undo) comes from the model.
//
// Groups are sections of kind `.group` between Pinned and the date buckets: a collapsible header with
// rename and delete, an inline name field, and a "Move to group" submenu on each row. Drag a row onto
// a group to move it there, onto the date area to take it out, and a group header onto another to
// reorder. The drag payload is only a tagged id; each drop is an intent and the model updates the list.
//
// The filter field (not in the archived view) sends setChatFilter per edit: the model answers with one
// `.matches` section whose rows carry a snippet, and clearing the text (or Escape on macOS, Cmd+F
// focuses it) restores the list. On iOS it is the navigation bar's search field; on macOS a field in
// the bar above the list. A row with no time (updatedAtMs 0) is a hit for a chat the list has not loaded.

import SwiftUI

struct ChatListScreen: View {
    let view: ChatListView
    let send: (Intent) -> Void
    /// Wide layout: rows select a conversation beside the list instead of pushing it.
    var wide = false

    /// The drop target under a drag: a group id, or `ungroupedKey` for the date area.
    @State private var dropOver: String?
    /// The filter field's text; the model owns what it does (see `view.filter`).
    @State private var filterText = ""
    #if os(macOS)
    @FocusState private var filterFocused: Bool
    #endif

    private var canEdit: Bool { view.canWrite && !view.archived }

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
        .onChange(of: filterText) { _, new in
            if new != view.filter { send(.setChatFilter(query: new)) }
        }
        // The archived view has no filter and the model clears it: drop the text too.
        .onChange(of: view.archived) { _, _ in filterText = "" }
        #if os(iOS)
        .modifier(FilterSearchable(text: $filterText, enabled: view.canFilter))
        #endif
        #if os(iOS)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button { send(.startNewChatGroup(chatId: nil)) } label: {
                    Label(controlLabel(control: .newGroup), systemImage: "folder.badge.plus")
                }
                .disabled(!view.canWrite || view.archived)
                .help(controlTooltip(control: .newGroup, mac: true))
            }
            ToolbarItem(placement: .topBarTrailing) {
                Button { send(.openChat(chatId: nil)) } label: {
                    Label(controlLabel(control: .newThread), systemImage: "square.and.pencil")
                }
                .disabled(!view.canWrite)
                .help(controlTooltip(control: .newThread, mac: true))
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
    private var filterField: some View {
        TextField("Filter threads", text: $filterText)
            .otField(focused: filterFocused)
            .otFont(.body)
            .focused($filterFocused)
            .onExitCommand { filterText = "" }
            .accessibilityLabel("Filter threads")
            .background {
                // Cmd+F focuses the field; the button itself is never seen.
                Button("") { filterFocused = true }
                    .keyboardShortcut("f", modifiers: .command)
                    .opacity(0)
                    .accessibilityHidden(true)
            }
    }

    private var newChatBar: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                if view.canFilter { filterField }
                else { Spacer(minLength: 0) }
                controlButton(.newThread, systemImage: "square.and.pencil", enabled: view.canWrite) {
                    send(.selectChat(chatId: nil))
                }
                if !view.archived {
                    controlButton(.newGroup, systemImage: "folder.badge.plus", enabled: view.canWrite) {
                        send(.startNewChatGroup(chatId: nil))
                    }
                }
            }
            if !view.canWrite, let reason = view.writeDisabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .otPadding(.md)
    }

    /// An icon-only button whose tooltip and accessibility label come from app-core.
    private func controlButton(
        _ control: Control, systemImage: String, enabled: Bool, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Image(systemName: systemImage)
        }
        .buttonStyle(.borderless)
        .disabled(!enabled)
        .help(view.writeDisabledReason ?? controlTooltip(control: control, mac: true))
        .accessibilityLabel(controlLabel(control: control))
    }
    #endif

    @ViewBuilder
    private var content: some View {
        if let note = view.filterNote {
            Text(note)
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
                .otPadding(.horizontal, .md)
        }
        if view.sections.isEmpty && view.newGroup == nil {
            if view.loading {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                EmptyState(icon: "bubble.left", text: view.emptyMessage ?? "No threads yet.")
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
            guard view.renamingId == nil, view.renamingGroupId == nil, view.newGroup == nil,
                  press.modifiers.isEmpty,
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
        if view.newGroup != nil {
            NameField(initial: "", label: "New group name",
                      save: { send(.createChatGroup(name: $0)) },
                      cancel: { send(.cancelNewChatGroup) })
        }
        ForEach(view.sections, id: \.sectionKey) { section in
            if section.kind == .group, let groupId = section.groupId {
                groupSection(section, groupId: groupId)
            } else if section.kind == .settled {
                settledSection(section)
            } else {
                // Pinned, the Active header (no rows) and the date buckets. Pinned takes a dropped
                // row into Pinned; the rest take it out of its group and Settled, into Active.
                let pinned = section.kind == .pinned
                let key = pinned ? pinnedKey : ungroupedKey
                let target: ChatDropTarget = pinned ? .pinned : .active
                Section {
                    ForEach(section.rows, id: \.id) { row in
                        chatRow(row).chatDrop(key: key, target: target, over: $dropOver, send: send)
                    }
                } header: {
                    Text(section.title)
                        .otFont(.caption, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .chatDrop(key: key, target: target, over: $dropOver, send: send)
                }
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

    private func chatRow(_ row: ChatRowView, hideBadge: Bool = false) -> some View {
        ChatRow(row: row, send: send, wide: wide, renaming: view.renamingId == row.id, draggable: canEdit,
                hideBadge: hideBadge)
            .tag(row.id)
    }

    private func groupSection(_ section: ChatSectionView, groupId: String) -> some View {
        Section {
            if !section.collapsed {
                if section.rows.isEmpty {
                    Text("Drag a thread here")
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                } else {
                    ForEach(section.rows, id: \.id) { row in
                        chatRow(row).chatDrop(key: groupId, target: .group(groupId: groupId), group: groupId,
                                              over: $dropOver, send: send)
                    }
                }
            }
        } header: {
            if view.renamingGroupId == groupId {
                NameField(initial: section.title, label: "Group name",
                          save: { send(.renameChatGroup(groupId: groupId, name: $0)) },
                          cancel: { send(.cancelRenameChatGroup) })
            } else {
                GroupHeader(section: section, groupId: groupId, canEdit: canEdit, send: send)
                    .chatDrop(key: groupId, target: .group(groupId: groupId), group: groupId,
                              over: $dropOver, send: send)
            }
        }
    }

    /// The Settled section: a collapsed header with the loaded count, its rows (each with the reason
    /// it settled) and a "Show more" button while the daemon has more. It takes dropped rows, which
    /// settles them; dragging a row out onto Active reactivates it.
    private func settledSection(_ section: ChatSectionView) -> some View {
        let loaded = section.rows.count
        let plus = section.hasMore ? "+" : ""
        let showCount = loaded > 0 || (!section.collapsed && !section.loading)
        return Section {
            if !section.collapsed {
                if section.loading {
                    Text("Loading…").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                } else if section.rows.isEmpty {
                    Text("Nothing settled yet").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                } else {
                    ForEach(section.rows, id: \.id) { row in
                        chatRow(row, hideBadge: true)
                            .chatDrop(key: settledKey, target: .settled, over: $dropOver, send: send)
                    }
                }
                if section.loadingMore {
                    ProgressView().frame(maxWidth: .infinity).listRowSeparator(.hidden)
                } else if section.hasMore && !section.loading {
                    Button("Show more") { send(.loadMoreSettledChats) }
                        .otFont(.body)
                        .buttonStyle(.borderless)
                        .frame(maxWidth: .infinity)
                        .disabled(!section.canLoadMore)
                        .listRowSeparator(.hidden)
                }
            }
        } header: {
            Button { send(.toggleSettledChats) } label: {
                OTHStack(spacing: .sm) {
                    Image(systemName: section.collapsed ? "chevron.right" : "chevron.down")
                        .otFont(.micro, weight: .semibold)
                        .accessibilityHidden(true)
                    Text(section.title)
                        .otFont(.caption, weight: .semibold)
                        .lineLimit(1)
                    if showCount { Text("\(loaded)\(plus)").otFont(.caption) }
                    Spacer(minLength: 0)
                }
                .foregroundStyle(Tokens.Colors.textMuted)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(section.title)
            .accessibilityValue(section.collapsed ? "Collapsed" : "Expanded")
            .help(section.collapsed ? "Show settled threads" : "Hide settled threads")
            .chatDrop(key: settledKey, target: .settled, over: $dropOver, send: send)
        }
    }

}

private struct ChatRow: View {
    let row: ChatRowView
    let send: (Intent) -> Void
    let wide: Bool
    let renaming: Bool
    var draggable = false
    /// Inside Settled every row is settled: its caption says why, so the badge is redundant.
    var hideBadge = false

    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        #if os(macOS)
        label
            .contextMenu { menu }
            .overlay(alignment: .trailing) { moreButton }
            .onHover { hovering = $0 }
            .dragSource(draggable && !renaming ? "\(dragChatPrefix)\(row.id)" : nil)
        #else
        Button { send(wide ? .selectChat(chatId: row.id) : .openChat(chatId: row.id)) } label: { label }
            .buttonStyle(.plain)
            .contextMenu { menu }
            .dragSource(draggable && !renaming ? "\(dragChatPrefix)\(row.id)" : nil)
            .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                Button(role: .destructive) { send(.deleteChat(chatId: row.id)) } label: {
                    Label("Delete", systemImage: "trash")
                }
                .disabled(!row.canDelete)
                if let settle = row.actions.first(where: { $0.id == .settle || $0.id == .reactivate }) {
                    Button { send(.chatRowAction(chatId: row.id, action: settle.id)) } label: {
                        Label(settle.label, systemImage: settle.id == .settle ? "checkmark.circle" : "arrow.uturn.backward.circle")
                    }
                    .disabled(!settle.enabled)
                    .tint(Tokens.Colors.toneActive)
                }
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
                    .otField(focused: focused)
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
                                .otFont(.micro)
                                .foregroundStyle(Tokens.Colors.textMuted)
                                .accessibilityLabel("Pinned")
                        }
                        Text(row.title)
                            .otFont(.body, weight: .medium)
                            .foregroundStyle(Tokens.Colors.text)
                            .lineLimit(1)
                        if row.unread {
                            Circle()
                                .fill(OTTheme.toneActive)
                                .frame(width: 7, height: 7)
                                .accessibilityLabel("Unread")
                        }
                    }
                    if let snippet = row.snippet {
                        Text(snippet)
                            .otFont(.caption)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .lineLimit(2)
                    }
                    OTHStack(spacing: .sm) {
                        if row.running {
                            StatusDot(tone: .active, active: true)
                                .scaleEffect(0.75)
                                .accessibilityLabel("Running")
                            Text("Running")
                                .otFont(.caption)
                                .foregroundStyle(OTTheme.toneActive)
                            Text("·").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        // Clamp to now: a row stamped a moment ahead (clock skew, a turn that just
                        // started) would otherwise read "in 0 sec.".
                        if row.scheduled {
                            Image(systemName: "clock.arrow.circlepath")
                                .otFont(.micro)
                                .foregroundStyle(Tokens.Colors.textMuted)
                                .accessibilityHidden(true)
                            Text(row.scheduleName.map { "Scheduled · \($0)" } ?? "Scheduled")
                                .otFont(.caption)
                                .foregroundStyle(Tokens.Colors.textMuted)
                                .lineLimit(1)
                            Text("·").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        if let plan = row.planTitle {
                            Image(systemName: "list.bullet.rectangle")
                                .otFont(.micro)
                                .foregroundStyle(Tokens.Colors.textMuted)
                                .accessibilityHidden(true)
                            Text(plan)
                                .otFont(.caption)
                                .foregroundStyle(Tokens.Colors.textMuted)
                                .lineLimit(1)
                            Text("·").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        if row.settled && row.caption == nil && !hideBadge {
                            Text("Settled")
                                .otFont(.caption)
                                .foregroundStyle(Tokens.Colors.textMuted)
                            Text("·").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        if row.updatedAtMs > 0 {
                            Text(
                                min(Date(timeIntervalSince1970: TimeInterval(row.updatedAtMs) / 1000), .now),
                                format: .relative(presentation: .named, unitsStyle: .abbreviated)
                            )
                            .otFont(.caption)
                            .foregroundStyle(Tokens.Colors.textMuted)
                        }
                    }
                    if let caption = row.caption {
                        Text(caption)
                            .otFont(.caption)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .lineLimit(1)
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

    private func moveTo(_ target: GroupTargetView) {
        switch target.kind {
        case .group: send(.moveChatToGroup(chatId: row.id, groupId: target.groupId))
        case .newGroup: send(.startNewChatGroup(chatId: row.id))
        case .removeFromGroup: send(.moveChatToGroup(chatId: row.id, groupId: nil))
        }
    }

    @ViewBuilder
    private var menu: some View {
        ForEach(row.actions, id: \.id) { action in
            if action.destructive { Divider() }
            if action.id == .moveToGroup {
                Menu(action.label) {
                    ForEach(action.groupTargets, id: \.label) { target in
                        Button(target.label) { moveTo(target) }
                    }
                }
                .disabled(!action.enabled)
            } else if let on = action.checked {
                Toggle(isOn: Binding(get: { on }, set: { _ in
                    send(.chatRowAction(chatId: row.id, action: action.id))
                })) {
                    Text(action.label) + Text("   \(action.shortcut)").foregroundStyle(.secondary)
                }
                .disabled(!action.enabled)
            } else {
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
        }
        if !row.copyActions.isEmpty {
            Divider()
            ForEach(row.copyActions, id: \.label) { action in
                Button(action.label) { send(.copyText(text: action.text, label: action.toastLabel)) }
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

/// Drag payloads are tagged ids: a chat row or a group header.
private let dragChatPrefix = "chat:"
private let dragGroupPrefix = "group:"
/// The `dropOver` key of the date area.
private let ungroupedKey = "ungrouped"
/// The `dropOver` keys of the Pinned and Settled sections.
private let pinnedKey = "pinned"
private let settledKey = "settled"

/// A group header: a toggle with the title and thread count, then rename and delete. It drags to reorder.
private struct GroupHeader: View {
    let section: ChatSectionView
    let groupId: String
    let canEdit: Bool
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .sm) {
            Button { send(.toggleChatGroup(groupId: groupId)) } label: {
                OTHStack(spacing: .sm) {
                    Image(systemName: section.collapsed ? "chevron.right" : "chevron.down")
                        .otFont(.micro, weight: .semibold)
                        .accessibilityHidden(true)
                    Text(section.title)
                        .otFont(.caption, weight: .semibold)
                        .lineLimit(1)
                    Text("\(section.rows.count)").otFont(.caption)
                    Spacer(minLength: 0)
                }
                .foregroundStyle(Tokens.Colors.textMuted)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(section.title)
            .accessibilityValue(section.collapsed ? "Collapsed" : "Expanded")
            Button { send(.startRenameChatGroup(groupId: groupId)) } label: {
                Label("Rename group", systemImage: "pencil").labelStyle(.iconOnly)
            }
            .help("Rename group")
            Button { send(.deleteChatGroup(groupId: groupId)) } label: {
                Label("Delete group", systemImage: "trash").labelStyle(.iconOnly)
            }
            .help("Delete group (its threads stay, ungrouped)")
        }
        .buttonStyle(.borderless)
        .foregroundStyle(Tokens.Colors.textMuted)
        .disabled(!canEdit)
        .dragSource(canEdit ? "\(dragGroupPrefix)\(groupId)" : nil)
    }
}

/// An inline name field (a group's name): Return or leaving it saves a changed, non-blank name,
/// anything else (or Esc) cancels.
private struct NameField: View {
    let initial: String
    let label: String
    let save: (String) -> Void
    let cancel: () -> Void

    @State private var draft = ""
    @State private var done = false
    @FocusState private var focused: Bool

    var body: some View {
        TextField(label, text: $draft)
            .otField(focused: focused)
            .otFont(.body)
            .focused($focused)
            .onSubmit(commit)
            #if os(macOS)
            .onExitCommand { if !done { done = true; cancel() } }
            #endif
            .onAppear { draft = initial; focused = true }
            .onChange(of: focused) { _, now in if !now { commit() } }
    }

    private func commit() {
        // Return removes the field, which blurs it: only the first call counts.
        guard !done else { return }
        done = true
        let name = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        if !name.isEmpty, name != initial { save(name) } else { cancel() }
    }
}

#if os(iOS)
/// The navigation bar's search field as the filter, only while the model offers one.
private struct FilterSearchable: ViewModifier {
    @Binding var text: String
    let enabled: Bool

    func body(content: Content) -> some View {
        if enabled {
            content.searchable(text: $text, prompt: "Filter threads")
        } else {
            content
        }
    }
}
#endif

private extension View {
    /// Make a row or header draggable with `payload`; `nil` leaves it fixed.
    @ViewBuilder
    func dragSource(_ payload: String?) -> some View {
        if let payload { draggable(payload) } else { self }
    }

    /// Take a drop: a dragged row lands on `target` (Pinned, a group, Active or Settled); a dragged
    /// group header takes the place of `group` when this is a group.
    func chatDrop(key: String, target: ChatDropTarget, group: String? = nil, over: Binding<String?>,
                  send: @escaping (Intent) -> Void) -> some View {
        modifier(GroupDrop(key: key, target: target, group: group, over: over, send: send))
    }
}

private struct GroupDrop: ViewModifier {
    let key: String
    let target: ChatDropTarget
    let group: String?
    @Binding var over: String?
    let send: (Intent) -> Void

    func body(content: Content) -> some View {
        content
            .dropDestination(for: String.self) { items, _ in
                guard let item = items.first else { return false }
                if item.hasPrefix(dragChatPrefix) {
                    send(.dropChat(chatId: String(item.dropFirst(dragChatPrefix.count)), target: target))
                    return true
                }
                if item.hasPrefix(dragGroupPrefix), let group {
                    let id = String(item.dropFirst(dragGroupPrefix.count))
                    if id != group { send(.moveChatGroup(groupId: id, targetId: group)) }
                    return true
                }
                return false
            } isTargeted: { targeted in
                if targeted { over = key } else if over == key { over = nil }
            }
            .background(over == key ? OTTheme.selection : .clear)
    }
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
                    hovering ? Tokens.Colors.text.opacity(Tokens.Opacity.hover) : .clear,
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
                    .foregroundStyle(OTTheme.toneActive)
            }
        }
        .otPadding(.vertical, .md)
        .otPadding(.horizontal, .md)
        .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.border))
        .shadow(color: .black.opacity(Tokens.Opacity.shadow), radius: 8, y: 2)
    }
}

private extension ChatSectionView {
    /// Group titles may repeat, so a group is keyed by its id.
    var sectionKey: String { groupId ?? title }
}
