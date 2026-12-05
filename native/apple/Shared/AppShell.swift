// The app shell: a sidebar on macOS, tabs on iOS. Navigation is driven by the model: the shell
// renders `view.screen` and turns taps into intents (open tab, back). It owns no NavigationStack
// path, so there is no second source of truth to drift from app-core's `can_go_back`.

import SwiftUI

struct AppShell: View {
    @ObservedObject var model: AppModel
    @Environment(\.scenePhase) private var scenePhase
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif

    var body: some View {
        CommanderHost(commander: model.view?.commander, send: model.send) {
            #if os(macOS)
            MacShell(model: model)
                .toastOverlay(
                    toasts: model.view?.toasts ?? [], overflow: model.view?.toastOverflow ?? 0,
                    send: model.send)
                .onAppear { model.send(.setWidthClass(width: .wide)) }
                .modifier(HistoryKeys(model: model))
                .modifier(ActionChordKeys(model: model))
            #else
            PhoneShell(model: model)
                .onChange(of: sizeClass, initial: true) { _, size in
                    model.send(.setWidthClass(width: size == .regular ? .wide : .narrow))
                }
                // ⌘K from a hardware keyboard; the toolbar magnifier covers touch.
                .background {
                    Button("Open Commander") { model.send(.toggleCommander) }
                        .keyboardShortcut("k", modifiers: .command)
                        .opacity(0)
                        .frame(width: 0, height: 0)
                        .accessibilityHidden(true)
                }
                // ⌘← / ⌘→ from a hardware keyboard walk the history. A key command yields to the
                // system's text editing by default (`wantsPriorityOverSystemBehavior` is off), so
                // in a focused text field they still move the caret.
                .background {
                    HStack(spacing: 0) {
                        Button("Back") { model.send(.historyBack) }
                            .keyboardShortcut(.leftArrow, modifiers: .command)
                            .disabled(!(model.view?.canGoHistoryBack ?? false))
                        Button("Forward") { model.send(.historyForward) }
                            .keyboardShortcut(.rightArrow, modifiers: .command)
                            .disabled(!(model.view?.canGoForward ?? false))
                    }
                    .opacity(0)
                    .frame(width: 0, height: 0)
                    .accessibilityHidden(true)
                }
            #endif
        }
        // The OS can install or remove the speech model while the app is away: ask again on return.
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { model.send(.checkDictationModel) }
        }
    }
}

#if os(macOS)
/// ⌘← / ⌘→ walk the navigation history (app-core's `historyBack` / `historyForward`), like a
/// browser. They are not menu key equivalents, which would take them from text fields, where they
/// move the caret: a local key monitor sees them first and lets them through whenever text has
/// focus (an `NSText`, which every field editor and text view is) or the history has nowhere to go.
private struct HistoryKeys: ViewModifier {
    let model: AppModel
    @State private var monitor: Any?

    private static let leftArrow: UInt16 = 123
    private static let rightArrow: UInt16 = 124

    func body(content: Content) -> some View {
        content
            .onAppear {
                guard monitor == nil else { return }
                monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
                    MainActor.assumeIsolated { handle(event) ? nil : event }
                }
            }
            .onDisappear {
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
            }
    }

    /// Whether `event` moved through the history (and is used up).
    @MainActor
    private func handle(_ event: NSEvent) -> Bool {
        let modifiers = event.modifierFlags.intersection([.command, .shift, .option, .control])
        guard modifiers == .command,
              event.keyCode == Self.leftArrow || event.keyCode == Self.rightArrow,
              !(event.window?.firstResponder is NSText),
              !(event.window?.firstResponder is OTTerminalResponder),
              let view = model.view
        else { return false }
        if event.keyCode == Self.leftArrow, view.canGoHistoryBack {
            model.send(.historyBack)
            return true
        }
        if event.keyCode == Self.rightArrow, view.canGoForward {
            model.send(.historyForward)
            return true
        }
        return false
    }
}
#endif

extension Tab {
    var label: String {
        switch self {
        case .plans: "Plans"
        case .chats: "Threads"
        case .scheduled: "Scheduled"
        case .projects: "Projects"
        case .repositories: "Repositories"
        case .issues: "Issues"
        case .search: "Search"
        case .usage: "Usage"
        case .settings: "Settings"
        }
    }

    var icon: String {
        switch self {
        case .plans: "list.bullet.rectangle"
        case .chats: "bubble.left"
        case .scheduled: "clock.arrow.circlepath"
        case .projects: "folder"
        case .repositories: "externaldrive.connected.to.line.below"
        case .issues: "exclamationmark.circle"
        case .search: "magnifyingglass"
        case .usage: "chart.xyaxis.line"
        case .settings: "gearshape"
        }
    }
}

#if os(macOS)
private struct MacShell: View {
    @ObservedObject var model: AppModel

    /// The chat list and the conversation beside it, when the Chats tab is showing.
    private var chats: (list: ChatListView, selected: ChatView?)? {
        switch model.view?.screen {
        case let .chatList(list, selected): (list, selected)
        case let .chat(view, list): (list, view)
        default: nil
        }
    }

    /// The selected row: the page on show while Settings is selected, the tab otherwise.
    private var selection: Binding<SidebarItem?> {
        Binding(
            get: {
                guard let view = model.view else { return .tab(.plans) }
                if let page = view.settingsPages.first(where: \.selected)?.page {
                    return .settingsPage(page)
                }
                return .tab(view.tab)
            },
            set: { item in
                switch item {
                case let .tab(tab): model.send(.openTab(tab: tab))
                case let .settingsPage(page): model.send(.openSettingsPage(page: page))
                case nil: break
                }
            }
        )
    }

    private var tabs: some View {
        // Equatable: the list is diffed again only when a tab, a count or the selection changes,
        // not on every push (a streaming reply pushes many times a second).
        SidebarTabs(
            tabs: model.view?.tabs ?? [], settingsPages: model.view?.settingsPages ?? [],
            selected: selection.wrappedValue, select: { selection.wrappedValue = $0 }
        )
        .equatable()
        // The system sidebar button belongs to this column and cannot carry a tooltip; `body` adds
        // our own in its place, which stays in the toolbar while the sidebar is hidden.
        .toolbar(removing: .sidebarToggle)
        // Last, so the split view reads it. Wide enough for "Repositories" beside its count.
        .navigationSplitViewColumnWidth(min: 190, ideal: 200, max: 260)
    }

    /// The split view's columns, from the model's `sidebarHidden` (⌘B). Hiding the sidebar leaves
    /// `hidden` showing: the content and detail of a three-column split, the detail of a two-column
    /// one. The toolbar's own sidebar button writes through, so both stay in step. The setter sends
    /// the value, never a toggle: the split view can write more than once for one click before the
    /// new view arrives, and a toggle compared against the old view would flip the sidebar back.
    /// `.automatic` says nothing about the sidebar (a split view built on a tab switch can write it),
    /// so it changes nothing.
    private func columns(hidden: NavigationSplitViewVisibility) -> Binding<NavigationSplitViewVisibility> {
        Binding(
            get: { model.view?.sidebarHidden == true ? hidden : .all },
            set: { new in
                guard new != .automatic else { return }
                model.send(.setSidebarHidden(hidden: new == hidden || new == .detailOnly))
            }
        )
    }

    @ViewBuilder private var terminalToggle: some View {
        if let panel = model.view?.terminalPanel {
            TerminalToggle(panel: panel) { model.send(.toggleTerminalPanel) }
        }
    }

    private var editor: ScheduleEditorView? {
        if case let .scheduleEditor(view, _, _) = model.view?.screen { view } else { nil }
    }

    var body: some View {
        splitView
            // Our sidebar button, with its tooltip, once for all three split views below (`tabs`
            // removes the system one).
            .toolbar {
                ToolbarItem(placement: .navigation) {
                    SidebarToggle(hidden: model.view?.sidebarHidden == true) { model.send(.toggleSidebar) }
                }
            }
    }

    @ViewBuilder
    private var splitView: some View {
        if model.view?.tab == .scheduled, let list = model.scheduleList {
            // Scheduled: tabs, then the schedule list, then the open schedule. The editor is a sheet.
            NavigationSplitView(columnVisibility: columns(hidden: .doubleColumn)) {
                tabs
            } content: {
                ScheduledScreen(view: list, send: model.send, selectedId: model.scheduleDetail?.scheduleId, wide: true)
                    .navigationSplitViewColumnWidth(min: 300, ideal: 360, max: 480)
                    // The palette's surface, like Settings, not the column's system grey.
                    .scrollContentBackground(.hidden)
                    .background(Tokens.Colors.surface)
                    .navigationTitle("Scheduled")
            } detail: {
                Group {
                    if let detail = model.scheduleDetail {
                        ScheduleDetailScreen(view: detail, send: model.send, wide: true)
                    } else {
                        EmptyState(icon: "clock.arrow.circlepath", text: "Select a schedule, or create one.")
                            .frame(maxHeight: .infinity)
                    }
                }
                .navigationTitle(model.scheduleDetail?.name ?? "Scheduled")
                .toolbar {
                    ToolbarItem(placement: .primaryAction) { terminalToggle }
                    ConnectionToolbarItem(connection: model.view?.connection)
                }
                .background(Tokens.Colors.surface)
                .terminalPanel(model)
            }
            .sheet(isPresented: Binding(
                get: { editor != nil },
                set: { if !$0 && editor != nil { model.send(.back) } }
            )) {
                if let editor {
                    ScheduleEditorSheet(view: editor, send: model.send, online: model.view?.connection.online ?? true)
                        .frame(width: 560, height: 720)
                }
            }
        } else if let chats {
            // Threads get a column of their own: tabs, then the thread list, then the conversation.
            NavigationSplitView(columnVisibility: columns(hidden: .doubleColumn)) {
                tabs
            } content: {
                ChatListScreen(view: chats.list, send: model.send, wide: true)
                    .navigationSplitViewColumnWidth(min: 240, ideal: 290, max: 400)
                    // The palette's surface, like Settings, not the column's system grey.
                    .scrollContentBackground(.hidden)
                    .background(Tokens.Colors.surface)
            } detail: {
                ChatDetail(model: model, list: chats.list, chat: chats.selected)
                    .terminalPanel(model)
            }
        } else {
            NavigationSplitView(columnVisibility: columns(hidden: .detailOnly)) {
                tabs
            } detail: {
                ScreenContainer(model: model)
                    .terminalPanel(model)
            }
        }
    }
}

/// What a sidebar row opens: a tab, or one of Settings' pages, listed under it while it is
/// selected.
private enum SidebarItem: Hashable {
    case tab(Tab)
    case settingsPage(SettingsPage)
}

/// Sends a click on the row that is already selected. `List(selection:)` calls its setter only
/// when the selection changes, so without this, clicking Plans on a plan detail (which sits under
/// Plans and keeps it selected) never reaches app-core, which pops back to the tab's root.
private struct Reselect: ViewModifier {
    let item: SidebarItem
    let selected: SidebarItem?
    let select: (SidebarItem?) -> Void

    func body(content: Content) -> some View {
        content
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
            .simultaneousGesture(TapGesture().onEnded {
                // A click on another row is the List's own selection change; sending it here too
                // would open the tab twice.
                if selected == item { select(item) }
            })
    }
}

/// The sidebar: the tabs, with Settings' pages under it while it is selected.
private struct SidebarTabs: View, Equatable {
    let tabs: [TabEntry]
    let settingsPages: [SettingsPageEntry]
    let selected: SidebarItem?
    let select: (SidebarItem?) -> Void

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.tabs == rhs.tabs && lhs.settingsPages == rhs.settingsPages && lhs.selected == rhs.selected
    }

    var body: some View {
        List(selection: Binding(get: { selected }, set: select)) {
            ForEach(tabs, id: \.tab) { entry in
                let tab = entry.tab
                // The sidebar's system font ignores the user's text size; the token font follows it,
                // and the symbol follows the font. The system label spacing does not grow with it.
                OTHStack(spacing: .sm) {
                    Image(systemName: tab.icon)
                    Text(tab.label)
                    // Smaller than the label, so a row is as tall with a count as without.
                    if let count = entry.count {
                        Spacer(minLength: 0)
                        Text("\(count)")
                            .otFont(.caption)
                            .monospacedDigit()
                            .foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                .otFont(.body)
                .accessibilityElement(children: .combine)
                .modifier(Reselect(item: .tab(tab), selected: selected, select: select))
                .tag(SidebarItem.tab(tab))
                if tab == .settings {
                    // Empty unless Settings is selected (app-core's `settingsPages`).
                    ForEach(settingsPages, id: \.page) { entry in
                        Text(entry.label)
                            .otFont(.body)
                            .otPadding(.leading, .xl)
                            .tag(SidebarItem.settingsPage(entry.page))
                    }
                }
            }
        }
    }
}

/// The toolbar's sidebar button, with the action and shortcut as its tooltip (app-core's words).
/// One click sends one `toggleSidebar`; the split view's own button is removed, so the column
/// binding is not written by a click on it.
private struct SidebarToggle: View {
    let hidden: Bool
    let toggle: () -> Void

    var body: some View {
        let control: Control = hidden ? .showSidebar : .hideSidebar
        Button(action: toggle) {
            Label(controlLabel(control: control), systemImage: "sidebar.left")
        }
        .help(controlTooltip(control: control, mac: true))
    }
}

/// The conversation column: the open chat, or a prompt to pick or start one.
private struct ChatDetail: View {
    @ObservedObject var model: AppModel
    @ByReference var list: ChatListView
    @ByReference var chat: ChatView?

    /// Open only when a chat with a drawer is shown; the setter toggles only on a real change.
    private var drawerOpen: Binding<Bool> {
        guard let chat, chat.drawer != nil else { return .constant(false) }
        return chat.drawerBinding(send: model.send)
    }

    var body: some View {
        VStack(spacing: 0) {
            if let connection = model.view?.connection, connection.banner != nil {
                ConnectionBannerView(problem: nil, connection: connection, send: model.send)
                    .otPadding([.horizontal, .top], .lg)
            }
            if let chat {
                ChatScreen(view: chat, send: model.send, online: model.view?.connection.online ?? true)
            } else {
                EmptyState(icon: "bubble.left", text: "Select a thread, or start a new one.")
                    .frame(maxHeight: .infinity)
            }
        }
        // The Mac's window title is this one: what the chat in focus needs and its title
        // (app-core's `windowTitle`), so a waiting agent shows in the Dock and Mission Control.
        .navigationTitle(chat == nil ? "Threads" : model.view?.windowTitle ?? "Threads")
        .inspector(isPresented: drawerOpen) {
            if let drawer = chat?.drawer {
                ChatDrawer(view: drawer, send: model.send)
                    .inspectorColumnWidth(min: 260, ideal: 300, max: 420)
            }
        }
        .toolbar {
            if let chat, chat.drawer != nil {
                ToolbarItem(placement: .primaryAction) {
                    ChatDrawerToggle(open: chat.drawerOpen) { model.send(.toggleChatDrawer) }
                }
            }
            ToolbarItem(placement: .primaryAction) {
                if let panel = model.view?.terminalPanel {
                    TerminalToggle(panel: panel) { model.send(.toggleTerminalPanel) }
                }
            }
            ConnectionToolbarItem(connection: model.view?.connection)
        }
        .background(Tokens.Colors.surface)
    }
}
#else
private struct PhoneShell: View {
    @ObservedObject var model: AppModel

    var body: some View {
        TabView(selection: model.tab) {
            ForEach(model.view?.tabs.map(\.tab) ?? [], id: \.self) { tab in
                // One screen exists at a time; the other tabs are empty until selected.
                Group {
                    if model.view?.tab == tab {
                        // Inside the tab, so the region sits above the tab bar.
                        ScreenContainer(model: model)
                            .toastOverlay(
                                toasts: model.view?.toasts ?? [], overflow: model.view?.toastOverflow ?? 0,
                                send: model.send)
                    } else {
                        Color.clear
                    }
                }
                .tabItem { Label(tab.label, systemImage: tab.icon) }
                .tag(tab)
            }
        }
        .tint(OTTheme.toneActive)
    }
}
#endif

/// Title, back button, connection pill and banner around the current screen.
struct ScreenContainer: View {
    @ObservedObject var model: AppModel

    var body: some View {
        NavigationStack {
            Group {
                if let view = model.view {
                    VStack(spacing: 0) {
                        if view.problem != nil || view.connection.banner != nil {
                            ConnectionBannerView(
                                problem: view.problem, connection: view.connection, send: model.send
                            )
                            .otPadding([.horizontal, .top], .lg)
                        }
                        ScreenContent(screen: view.screen, send: model.send, online: view.connection.online)
                    }
                    .navigationTitle(view.title)
                    #if os(iOS)
                    .navigationBarTitleDisplayMode(.inline)
                    #endif
                    .toolbar {
                        if view.canGoBack {
                            ToolbarItem(placement: .navigation) {
                                Button { model.send(.back) } label: {
                                    Label("Back", systemImage: "chevron.backward")
                                }
                            }
                        }
                        #if os(iOS)
                        ToolbarItem(placement: .primaryAction) {
                            Button { model.send(.openCommander) } label: {
                                Label("Open Commander", systemImage: "magnifyingglass")
                            }
                        }
                        #else
                        ToolbarItem(placement: .primaryAction) {
                            TerminalToggle(panel: view.terminalPanel) { model.send(.toggleTerminalPanel) }
                        }
                        #endif
                        ConnectionToolbarItem(connection: view.connection)
                    }
                } else {
                    Text("Connecting…")
                        .otFont(.body)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .background(Tokens.Colors.surface)
        }
        .environment(\.otAvatar, AvatarLookup { model.avatar($0) })
    }
}

/// The connection state: its tone's dot alone, with the label beside it while the pointer is over it.
/// The tooltip carries the detail, and VoiceOver reads the whole status.
struct ConnectionPill: View {
    let connection: ConnectionView
    @State private var hovering = false

    var body: some View {
        OTHStack(spacing: .xs) {
            if hovering {
                Text(connection.label)
                    .otFont(.caption, weight: .medium)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .transition(.opacity)
            }
            Circle().fill(connection.tone.color).frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
        }
        .otPadding(.horizontal, .xs)
        .contentShape(Rectangle())
        .onHover { over in withAnimation(.easeOut(duration: 0.15)) { hovering = over } }
        .help(connection.detail ?? connection.label)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([connection.label, connection.detail].compactMap { $0 }.joined(separator: ", "))
    }
}

/// The toolbar item that holds `ConnectionPill`, without the shared glass capsule macOS 26 draws
/// behind toolbar items, so only the dot shows.
struct ConnectionToolbarItem: ToolbarContent {
    let connection: ConnectionView?

    var body: some ToolbarContent {
        if #available(iOS 26, macOS 26, *) {
            ToolbarItem(placement: .primaryAction) { pill }.sharedBackgroundVisibility(.hidden)
        } else {
            ToolbarItem(placement: .primaryAction) { pill }
        }
    }

    @ViewBuilder private var pill: some View {
        if let connection { ConnectionPill(connection: connection) }
    }
}

struct ScreenContent: View {
    let screen: ScreenView
    let send: (Intent) -> Void
    var online = true

    var body: some View {
        switch screen {
        case let .plans(view): PlansScreen(view: view, send: send)
        case let .planDetail(view): PlanDetailScreen(view: view, send: send)
        case let .taskDetail(view): TaskDetailScreen(view: view, send: send)
        case let .run(view): RunScreen(view: view, send: send)
        case let .projects(view): ProjectsScreen(view: view, send: send)
        case let .projectDetail(view): ProjectDetailScreen(view: view, send: send)
        case let .projectEditor(view): ProjectEditorScreen(view: view, send: send)
        case let .repositories(view): RepositoriesScreen(view: view, send: send)
        case let .repositoryDetail(view): RepositoryDetailScreen(view: view, send: send)
        case let .issues(view): IssuesScreen(view: view, send: send)
        case let .search(view): SearchScreen(view: view, send: send)
        case let .usage(view): UsageScreen(view: view, send: send)
        case let .settings(view): SettingsScreen(view: view, send: send)
        // The compact layout: the list, and a conversation pushed over it. The Mac shows both side
        // by side in `MacShell`, so these cases serve iOS.
        case let .chatList(view, _): ChatListScreen(view: view, send: send)
        case let .chat(view, _): ChatScreen(view: view, send: send, online: online)
        // The compact layout: the list, a detail pushed over it, and the editor full screen. The Mac
        // draws these side by side, with the editor as a sheet, in `MacShell`.
        case let .scheduled(view): ScheduledScreen(view: view, send: send)
        case let .scheduleDetail(view, _): ScheduleDetailScreen(view: view, send: send)
        case let .scheduleEditor(view, _, _): ScheduleEditorSheet(view: view, send: send, online: online)
        }
    }
}
