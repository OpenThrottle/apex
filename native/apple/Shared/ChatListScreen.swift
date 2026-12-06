// The threads list page (ADR-24): a toolbar (title filter with a "Messages" switch for full-text
// search, Group, Sort, New thread), status tabs with counts, and rows under group headers. A row
// has a status dot, the title over its project and branch, what the agent is doing or asking in
// its tone, the last activity and an inline Reply, Approve or Review; the menu, inline rename,
// groups with drag between them, the undo toast and "Load more" stay. On macOS the page fills the
// detail area like Plans and a thread opens on its own screen (`OpenChat`, Back returns); on iOS
// it is the screen the conversation is pushed over. Every decision (what a tab holds, what can be
// renamed, when to undo) comes from the model.
//
// Groups are sections of kind `.group`: a collapsible header with rename and delete, an inline name
// field, and a "Move to group" submenu on each row. Drag a row onto a group to move it there, onto
// the date area to take it out, and a group header onto another to reorder. The drag payload is only
// a tagged id; each drop is an intent and the model updates the list.
//
// By default the filter field sends `setChatTitleFilter` per edit (the daemon filters, so every
// page matches). The "Messages" switch makes the same field a full-text search (`setChatFilter`):
// the model answers with one `.matches` section whose rows carry a snippet. Switching moves the
// text to the other filter and clears the one it leaves; Escape clears it, `/` or Cmd+F focuses it.

import SwiftUI

/// The list page, with the Needs-you panel beside it on a wide window (folded from the panel's
/// header or the toolbar button) and as a sheet on a narrow one and on iOS.
struct ChatListScreen: View {
    let view: ChatListView
    let send: (Intent) -> Void

    /// The Needs-you column is open (a wide window), or its sheet is up (a narrow one).
    @State private var panelOpen = true
    @State private var panelSheet = false
    private let scale = OTScale()

    var body: some View {
        GeometryReader { geometry in
            // Wide enough that the list keeps its rows beside the panel.
            let wide = geometry.size.width >= scale(.list) * 2.25
            HStack(spacing: 0) {
                ChatListPage(
                    view: view, send: send,
                    panelShown: wide ? panelOpen : panelSheet,
                    togglePanel: { if wide { panelOpen.toggle() } else { panelSheet.toggle() } }
                )
                if wide, panelOpen, let panel = view.needsYou {
                    Divider()
                    NeedsYouPanelContent(panel: panel, send: send, sheet: false, onHide: { panelOpen = false })
                        .frame(width: scale(.list))
                        .background(Tokens.Colors.surface)
                }
            }
            .sheet(isPresented: Binding(
                get: { !wide && panelSheet && view.needsYou != nil },
                set: { panelSheet = $0 }
            )) {
                if let panel = view.needsYou {
                    NeedsYouPanelContent(panel: panel, send: send, sheet: true, onHide: { panelSheet = false })
                        #if os(macOS)
                        .frame(minWidth: scale(.list), minHeight: scale(.list) * 2)
                        #endif
                        .presentationDetents([.large])
                }
            }
        }
    }
}

private struct ChatListPage: View {
    let view: ChatListView
    let send: (Intent) -> Void
    let panelShown: Bool
    let togglePanel: () -> Void

    /// The drop target under a drag: a group id, or `ungroupedKey` for the date area.
    @State private var dropOver: String?
    /// The filter field's text, and whether it searches messages (`setChatFilter`) or titles.
    @State private var filterText: String
    @State private var messages: Bool
    @FocusState private var filterFocused: Bool

    init(
        view: ChatListView, send: @escaping (Intent) -> Void,
        panelShown: Bool, togglePanel: @escaping () -> Void
    ) {
        self.view = view
        self.send = send
        self.panelShown = panelShown
        self.togglePanel = togglePanel
        _messages = State(initialValue: !view.filter.isEmpty)
        _filterText = State(initialValue: view.filter.isEmpty ? view.titleFilter : view.filter)
    }

    private var canEdit: Bool { view.canWrite && !view.archived }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            toolbar
            UnderlineTabs(
                label: "Thread status", tabs: view.tabs,
                pick: { index in
                    if let tab = chatTabAt(index: UInt32(index)) { send(.setChatTab(tab: tab)) }
                }
            )
            if !view.canWrite, let reason = view.writeDisabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if let banner = view.banner {
                Banner(text: banner, tone: view.bannerTone)
            }
            content
        }
        .otPadding([.horizontal, .top], .lg)
        .overlay(alignment: .bottom) {
            if let undo = view.undo {
                UndoToast(undo: undo, send: send)
                    .otPadding(.md)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
        }
        .animation(.easeInOut(duration: 0.2), value: view.undo)
        // `/` focuses the filter from anywhere in the list; inside the field it types a slash.
        .onKeyPress("/") {
            guard !filterFocused else { return .ignored }
            filterFocused = true
            return .handled
        }
        .background {
            // Cmd+F focuses the field too; the button itself is never seen.
            Button("") { filterFocused = true }
                .keyboardShortcut("f", modifiers: .command)
                .opacity(0)
                .accessibilityHidden(true)
        }
        #if os(iOS)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button { send(.startNewChatGroup(chatId: nil)) } label: {
                    Label(controlLabel(control: .newGroup), systemImage: "folder.badge.plus")
                }
                .disabled(!canEdit || view.grouping != .yourGroups)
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

    // MARK: Toolbar

    private func setFilter(_ text: String, messages: Bool) {
        if messages { send(.setChatFilter(query: text)) } else { send(.setChatTitleFilter(title: text)) }
    }

    private var filterField: some View {
        FilterField(
            placeholder: messages ? "Search messages in threads" : "Filter threads by title",
            label: messages ? "Search thread messages" : "Filter threads",
            text: $filterText, focused: $filterFocused
        )
        .onChange(of: filterText) { _, new in setFilter(new, messages: messages) }
    }

    private var controls: some View {
        OTHStack(spacing: .sm) {
            if let panel = view.needsYou {
                ToolbarToggle(
                    title: panel.badgeLabel, isOn: panelShown,
                    help: panelShown ? "Hide the Needs you panel" : "Show the Needs you panel",
                    toggle: togglePanel
                )
            }
            ToolbarToggle(
                title: "Messages", isOn: messages,
                help: messages
                    ? "Searching message text; switch back to titles"
                    : "Search the text of every message instead of titles"
            ) {
                let text = filterText
                if !text.isEmpty {
                    setFilter("", messages: messages)
                    setFilter(text, messages: !messages)
                }
                messages.toggle()
            }
            RadioMenu(
                label: "Group",
                options: view.groupingOptions.map { .init(value: $0.grouping, label: $0.label, selected: $0.selected) },
                pick: { send(.setChatGrouping(grouping: $0)) }
            )
            RadioMenu(
                label: "Sort",
                options: view.sortOptions.map { .init(value: $0.sort, label: $0.label, selected: $0.selected) },
                pick: { send(.setChatSort(sort: $0)) }
            )
            #if os(macOS)
            if view.grouping == .yourGroups && !view.archived {
                Button("New group") { send(.startNewChatGroup(chatId: nil)) }
                    .disabled(!view.canWrite)
                    .help(view.writeDisabledReason ?? controlTooltip(control: .newGroup, mac: true))
                    .accessibilityLabel(controlLabel(control: .newGroup))
            }
            Button { send(.openChat(chatId: nil)) } label: {
                Label("New thread", systemImage: "square.and.pencil")
            }
            .buttonStyle(.borderedProminent)
            .tint(OTTheme.toneActive)
            .disabled(!view.canWrite)
            .help(view.writeDisabledReason ?? controlTooltip(control: .newThread, mac: true))
            .accessibilityLabel(controlLabel(control: .newThread))
            #endif
        }
        .fixedSize(horizontal: true, vertical: false)
    }

    private var toolbar: some View {
        ViewThatFits(in: .horizontal) {
            OTHStack(spacing: .sm) {
                filterField
                controls
            }
            // Too narrow for the controls on one line (a phone): they scroll sideways under the field.
            OTVStack(alignment: .leading, spacing: .sm) {
                filterField
                ScrollView(.horizontal, showsIndicators: false) {
                    controls.fixedSize()
                }
            }
        }
    }

    // MARK: Content

    @ViewBuilder
    private var content: some View {
        if let note = view.filterNote {
            Text(note)
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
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
    }

    private var list: some View {
        #if os(macOS)
        List { sections }
        .listStyle(.plain)
        .scrollContentBackground(.hidden)
        .focusable()
        .onKeyPress(phases: .down) { press in
            // Only a bare letter, and never while a row's rename field is open. The composer and
            // search fields are outside this list, so they never reach here.
            guard view.renamingId == nil, view.renamingGroupId == nil, view.newGroup == nil,
                  press.modifiers.isEmpty, press.characters.count == 1
            else { return .ignored }
            // A number key presses the Needs-you request's button that carries it.
            if press.characters.first?.isNumber == true {
                guard let panel = view.needsYou, let intent = needsYouKeyIntent(panel, key: press.characters)
                else { return .ignored }
                send(intent)
                return .handled
            }
            guard press.characters.first?.isLetter == true else { return .ignored }
            send(.chatShortcut(key: press.characters))
            return .handled
        }
        #else
        List { sections }
        .listStyle(.plain)
        .scrollContentBackground(.hidden)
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
                    SectionTitle(section: section)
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
        ChatRow(row: row, send: send, renaming: view.renamingId == row.id, draggable: canEdit,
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
    let renaming: Bool
    var draggable = false
    /// Inside Settled every row is settled: its caption says why, so the badge is redundant.
    var hideBadge = false

    @State private var draft = ""
    @FocusState private var focused: Bool
    @State private var hovering = false

    private func open() { send(.openChat(chatId: row.id)) }

    var body: some View {
        #if os(macOS)
        label
            .background(
                hovering ? Tokens.Colors.border.opacity(Tokens.Opacity.wash) : .clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
            .contentShape(Rectangle())
            .onTapGesture { if !renaming { open() } }
            .contextMenu { menu }
            .onHover { hovering = $0 }
            .dragSource(draggable && !renaming ? "\(dragChatPrefix)\(row.id)" : nil)
        #else
        Button(action: open) { label }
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

    /// What the agent is doing or asking: the lead word, then the line, in the row's tone.
    @ViewBuilder
    private var note: some View {
        if !row.lead.isEmpty || !row.line.isEmpty {
            (Text(row.lead).fontWeight(.semibold) + Text(row.line.isEmpty ? "" : " \(row.line)"))
                .otFont(.caption)
                .foregroundStyle(row.tone.color)
                .lineLimit(1)
        }
    }

    private var inlineAction: some View {
        Group {
            if let action = row.inlineAction {
                Button(action.label) {
                    send(action.action == .review ? .reviewChat(chatId: action.chatId) : .openChat(chatId: action.chatId))
                }
                    .controlSize(.small)
                    // Never squeezed into a column of letters beside a long title on a phone.
                    .lineLimit(1)
                    .fixedSize()
                    .accessibilityLabel("\(action.label) \(row.title)")
            }
        }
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
                StatusDot(tone: row.tone, active: row.running)
                    .accessibilityLabel(row.running ? "Running" : "")
                OTVStack(alignment: .leading, spacing: .xxs) {
                    titleLine
                    metaLine
                    #if os(iOS)
                    note
                    #endif
                    if let snippet = row.snippet {
                        Text(snippet)
                            .otFont(.caption)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .lineLimit(2)
                    }
                }
                .layoutPriority(2)
                OTSpacer(minLength: .xs)
                #if os(macOS)
                note.layoutPriority(0)
                #endif
                // Empty when the time is not known (a search hit for a thread the list has not loaded).
                Text(row.lastActivity)
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(1)
                    .fixedSize()
                    .layoutPriority(1)
                inlineAction.layoutPriority(1)
                #if os(macOS)
                MoreButton { menu }
                #endif
            }
        }
        .otPadding(.vertical, .xs)
        .otPadding(.horizontal, .sm)
        .contentShape(Rectangle())
        .accessibilityElement(children: renaming ? .contain : .combine)
    }

    private var titleLine: some View {
        OTHStack(spacing: .sm) {
            if row.pinned {
                Image(systemName: "pin.fill")
                    .otFont(.micro)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .accessibilityLabel("Pinned")
            }
            Text(row.title)
                .otFont(.body, weight: .semibold)
                .foregroundStyle(Tokens.Colors.text)
                .lineLimit(1)
            if row.unread {
                Circle()
                    .fill(OTTheme.toneActive)
                    .frame(width: 7, height: 7)
                    .accessibilityLabel("Unread")
            }
        }
    }

    /// The project and branch, then the markers: scheduled, plan, settled and why.
    private var metaLine: some View {
        let place = [row.project, row.branch].compactMap { $0 }.joined(separator: " · ")
        return OTHStack(spacing: .sm) {
            if !place.isEmpty {
                Text(place).lineLimit(1)
            }
            if row.scheduled {
                Label(row.scheduleName.map { "Scheduled · \($0)" } ?? "Scheduled", systemImage: "clock.arrow.circlepath")
                    .lineLimit(1)
            }
            if let plan = row.planTitle {
                Label(plan, systemImage: "list.bullet.rectangle").lineLimit(1)
            }
            if row.settled && row.caption == nil && !hideBadge {
                Text("Settled")
            }
            if let caption = row.caption {
                Text(caption).lineLimit(1)
            }
        }
        .otFont(.caption)
        .foregroundStyle(Tokens.Colors.textMuted)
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

}

/// Drag payloads are tagged ids: a chat row or a group header.
private let dragChatPrefix = "chat:"
private let dragGroupPrefix = "group:"
/// The `dropOver` key of the date area.
private let ungroupedKey = "ungrouped"
/// The `dropOver` keys of the Pinned and Settled sections.
private let pinnedKey = "pinned"
private let settledKey = "settled"

/// A status or date section's title, with its row count; Needs you reads in the warning tone and
/// Working in the active one.
private struct SectionTitle: View {
    let section: ChatSectionView

    private var color: Color {
        switch section.kind {
        case .needsYou: Tokens.Colors.toneWarning
        case .working: Tokens.Colors.toneActive
        case .toReview: Tokens.Colors.toneSuccess
        default: Tokens.Colors.textMuted
        }
    }

    var body: some View {
        OTHStack(spacing: .sm) {
            Text(section.title).otFont(.caption, weight: .semibold)
            if !section.rows.isEmpty { Text("\(section.rows.count)").otFont(.caption).monospacedDigit() }
        }
        .foregroundStyle(color)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }
}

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
