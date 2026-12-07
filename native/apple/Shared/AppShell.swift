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

    /// The open conversation, on its own screen. The thread list is a full page like Plans, drawn
    /// by `ScreenContainer`; Back returns to it.
    private var chats: (list: ChatListView, selected: ChatView)? {
        if case let .chat(view, list) = model.view?.screen { (list, view) } else { nil }
    }

    /// The selected row: the page on show while Settings is selected, the tab otherwise.
    private var selection: Binding<SidebarItem?> {
        Binding(
            get: {
                guard let view = model.view else { return .tab(.plans) }
                if let page = view.settingsPages.first(where: \.selected)?.page {
                    return .settingsPage(page)
                }
                // The area on show, not the tab whose stack it sits on: a plan opened from an issue
                // marks Plans.
                return .tab(view.sidebarTab)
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
            tabs: model.view?.tabs ?? [], livePlans: model.view?.livePlans ?? [],
            liveThreads: model.view?.liveThreads ?? [],
            settingsPages: model.view?.settingsPages ?? [],
            settingsExpanded: model.view?.settingsExpanded ?? false, connection: model.view?.connection,
            selected: selection.wrappedValue, select: { selection.wrappedValue = $0 },
            send: model.send
        )
        .equatable()
        // The system sidebar button belongs to this column and cannot carry a tooltip; `body` adds
        // our own in its place, which stays in the toolbar while the sidebar is hidden.
        .toolbar(removing: .sidebarToggle)
        // Last, so the split view reads it. Wide enough for "Repositories" beside its count.
        .navigationSplitViewColumnWidth(min: Tokens.Layout.sidebar, ideal: 220, max: 300)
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
            // A thread opens on its own screen: tabs, then the conversation.
            NavigationSplitView(columnVisibility: columns(hidden: .detailOnly)) {
                tabs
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

/// The sidebar, as the Dioxus `TabBar` lays it out: a jump field, Plans with its live plans, the
/// Work and Library sections, and Settings with the connection state pinned to the foot. Labels,
/// counts, order and notes come from app-core; this only draws them.
private struct SidebarTabs: View, Equatable {
    let tabs: [TabEntry]
    let livePlans: [LivePlanView]
    let liveThreads: [LiveThreadView]
    let settingsPages: [SettingsPageEntry]
    /// The Settings group is open (app-core's `settingsExpanded`): its pages sit under the row.
    let settingsExpanded: Bool
    let connection: ConnectionView?
    let selected: SidebarItem?
    let select: (SidebarItem?) -> Void
    let send: (Intent) -> Void

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.tabs == rhs.tabs && lhs.livePlans == rhs.livePlans && lhs.liveThreads == rhs.liveThreads
            && lhs.settingsPages == rhs.settingsPages && lhs.settingsExpanded == rhs.settingsExpanded
            && lhs.connection == rhs.connection && lhs.selected == rhs.selected
    }

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private static let work: [Tab] = [.chats, .scheduled, .issues]
    private static let library: [Tab] = [.projects, .repositories, .search, .usage]

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            jumpField
            ScrollView {
                OTVStack(alignment: .leading, spacing: .md) {
                    OTVStack(alignment: .leading, spacing: .xs) {
                        row(.plans)
                        ForEach(livePlans, id: \.id) { plan in
                            LivePlanRow(plan: plan) {
                                if plan.opensRun {
                                    send(.openRun(planId: plan.id, runId: nil))
                                } else {
                                    send(.openPlan(planId: plan.id))
                                }
                            }
                        }
                    }
                    section("Work", Self.work)
                    section("Library", Self.library)
                }
            }
            foot
        }
        .otPadding(.horizontal, .sm)
        .otPadding(.vertical, .sm)
    }

    private var jumpField: some View {
        Button { send(.openCommander) } label: {
            OTHStack(spacing: .sm) {
                Image(systemName: Tab.search.icon)
                Text("Jump to…")
                Spacer(minLength: 0)
                Text("⌘K").otFont(.mono)
            }
            .otFont(.body)
            .foregroundStyle(Tokens.Colors.textMuted)
            .otPadding(.horizontal, .sm)
            .otPadding(.vertical, .xs)
            .background(Tokens.Colors.surface, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Jump to a plan, a thread or a command")
        .otPadding(.bottom, .sm)
    }

    private func section(_ title: String, _ list: [Tab]) -> some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            Text(title)
                .otFont(.caption, weight: .medium)
                .foregroundStyle(Tokens.Colors.textMuted)
                .otPadding(.horizontal, .sm)
            ForEach(list, id: \.self) { tab in
                row(tab)
                if tab == .chats {
                    ForEach(liveThreads, id: \.id) { thread in
                        LiveRow(
                            title: thread.title, tone: thread.tone, note: thread.note, detail: thread.detail,
                            needsYou: thread.needsYou, selected: thread.selected
                        ) { send(.openChat(chatId: thread.id)) }
                    }
                }
            }
        }
    }

    private func row(_ tab: Tab) -> some View {
        let entry = tabs.first(where: { $0.tab == tab })
        let count = entry?.count
        // "N need you" replaces the count, in the warning tone (app-core's `alert`).
        let alert = entry?.alert
        return SidebarRow(selected: selected == .tab(tab)) {
            select(.tab(tab))
        } content: {
            OTHStack(spacing: .sm) {
                Image(systemName: tab.icon)
                Text(tab.label)
                if let alert {
                    Spacer(minLength: 0)
                    Text(alert)
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.toneWarning)
                        .lineLimit(1)
                } else if let count {
                    Spacer(minLength: 0)
                    Text("\(count)")
                        .otFont(.caption)
                        .monospacedDigit()
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            .otFont(.body)
            .accessibilityElement(children: .combine)
        }
    }

    /// The Settings group, anchored to the foot: the Settings row heads it and its pages open
    /// beneath it, so expanding moves the row up and collapsing slides it back down.
    private var foot: some View {
        let onSettings = selected == .tab(.settings)
            || { if case .settingsPage = selected { return true } else { return false } }()
        return OTVStack(alignment: .leading, spacing: .xxs) {
            // The row itself reads as selected only while its pages are hidden.
            SidebarRow(selected: onSettings && !settingsExpanded) {
                if onSettings {
                    send(.toggleSettingsGroup)
                } else {
                    select(.tab(.settings))
                }
            } content: {
                OTHStack(spacing: .sm) {
                    Image(systemName: Tab.settings.icon)
                    Text(Tab.settings.label)
                    Spacer(minLength: 0)
                    Image(systemName: settingsExpanded ? "chevron.down" : "chevron.right")
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
                .otFont(.body)
                .accessibilityElement(children: .combine)
                .accessibilityValue(settingsExpanded ? "Expanded" : "Collapsed")
            }
            if settingsExpanded {
                OTVStack(alignment: .leading, spacing: .xxs) {
                    ForEach(settingsPages, id: \.page) { entry in
                        SidebarRow(selected: selected == .settingsPage(entry.page)) {
                            select(.settingsPage(entry.page))
                        } content: {
                            Text(entry.label).otFont(.body).otPadding(.leading, .xl)
                        }
                    }
                }
                .transition(
                    reduceMotion
                        ? .opacity : .move(edge: .bottom).combined(with: .opacity))
            }
            if let connection {
                OTHStack(spacing: .sm) {
                    Circle().fill(connection.tone.color)
                        .frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                    Text(connection.label)
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1)
                }
                .otPadding(.horizontal, .sm)
                .otPadding(.vertical, .xs)
                .help(connection.detail ?? connection.label)
                .accessibilityElement(children: .combine)
            }
        }
        .clipped()
        .animation(reduceMotion ? nil : .easeInOut(duration: 0.2), value: settingsExpanded)
    }
}

/// One sidebar row. The selected row gets the selection wash, not a solid accent.
private struct SidebarRow<Content: View>: View {
    let selected: Bool
    let action: () -> Void
    @ViewBuilder let content: Content

    private let scale = OTScale()

    var body: some View {
        Button(action: action) {
            content
                .frame(maxWidth: .infinity, alignment: .leading)
                .otPadding(.horizontal, .sm)
                .otPadding(.vertical, .xs)
                .frame(minHeight: scale(Tokens.Layout.sidebarRow))
                .background(
                    selected ? OTTheme.selection : Color.clear,
                    in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// One live plan under Plans, two lines: the tone dot and title, then (caption, indented under the
/// title) the status in its tone colour, the done/total count and a small progress bar. The count
/// and the bar sit in fixed columns; the bar's column stays reserved when the plan has no tasks.
/// The plan open on screen carries the selection wash.
private struct LivePlanRow: View {
    let plan: LivePlanView
    let open: () -> Void
    private let scale = OTScale()

    var body: some View {
        Button(action: open) {
            OTVStack(alignment: .leading, spacing: .xxs) {
                OTHStack(spacing: .sm) {
                    Circle().fill(plan.tone.color).frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                    Text(plan.title).otFont(.body).lineLimit(1).truncationMode(.tail)
                    Spacer(minLength: 0)
                }
                OTHStack(spacing: .sm) {
                    Text(plan.status)
                        .foregroundStyle(plan.needsYou ? Tokens.Colors.toneWarning : plan.tone.color)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    Spacer(minLength: 0)
                    Text(plan.total == 0 ? "" : "\(plan.done)/\(plan.total)")
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .monospacedDigit()
                        .lineLimit(1)
                        .frame(width: scale(36), alignment: .trailing)
                    ProgressBar(value: Float(plan.progress), tone: plan.tone == .neutral ? .active : plan.tone)
                        .frame(width: scale(32))
                        .opacity(plan.total == 0 ? 0 : 1)
                }
                .otFont(.caption)
                .otPadding(.leading, .md)
            }
            .otPadding(.horizontal, .md)
            .otPadding(.vertical, .sm)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                plan.selected ? OTTheme.selection : Color.clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(plan.selected ? .isSelected : [])
        .help("\(plan.title): \(plan.detail)")
    }
}

/// One live thread under Threads: a tone dot, the title and a short note
/// (amber when it needs you). The open thread carries the selection wash.
private struct LiveRow: View {
    let title: String
    let tone: Tone
    let note: String
    let detail: String
    let needsYou: Bool
    let selected: Bool
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            OTHStack(spacing: .sm) {
                Circle().fill(tone.color).frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                Text(title).otFont(.caption).lineLimit(1)
                Spacer(minLength: 0)
                Text(note)
                    .otFont(.caption)
                    .foregroundStyle(needsYou ? Tokens.Colors.toneWarning : Tokens.Colors.textMuted)
                    .lineLimit(1)
            }
            .otPadding(.leading, .md)
            .otPadding(.horizontal, .sm)
            .otPadding(.vertical, .xxs)
            .background(
                selected ? OTTheme.selection : Color.clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
        .help("\(title): \(detail)")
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

/// Hides the toolbar's title (macOS 15 and later) while the thread's breadcrumb is there; the window
/// title itself stays for the Dock and Mission Control.
private struct HidesWindowTitle: ViewModifier {
    let hides: Bool

    func body(content: Content) -> some View {
        if hides, #available(macOS 15, *) {
            content.toolbar(removing: .title)
        } else {
            content
        }
    }
}

/// The conversation column: the open chat, or a prompt to pick or start one.
private struct ChatDetail: View {
    @ObservedObject var model: AppModel
    @ByReference var list: ChatListView
    @ByReference var chat: ChatView

    /// Open only when a chat with a drawer is shown; the setter toggles only on a real change.
    private var drawerOpen: Binding<Bool> {
        guard chat.drawer != nil else { return .constant(false) }
        return chat.drawerBinding(send: model.send)
    }

    var body: some View {
        VStack(spacing: 0) {
            if let connection = model.view?.connection, connection.banner != nil {
                ConnectionBannerView(problem: nil, connection: connection, send: model.send)
                    .otPadding([.horizontal, .top], .lg)
            }
            // A thread not started draws the new thread page (`ChatView.newThread`).
            ChatScreen(view: chat, send: model.send, online: model.view?.connection.online ?? true)
        }
        // The Mac's window title is this one: what the chat in focus needs and its title
        // (app-core's `windowTitle`), so a waiting agent shows in the Dock and Mission Control.
        .navigationTitle(model.view?.windowTitle ?? "Threads")
        // The thread's toolbar carries its breadcrumb; the title beside it would repeat it.
        .modifier(HidesWindowTitle(hides: chat.toolbar.breadcrumb != nil))
        .inspector(isPresented: drawerOpen) {
            if let drawer = chat.drawer {
                ChatDrawer(view: drawer, copy: chat.copyActions, send: model.send)
                    .inspectorColumnWidth(min: 260, ideal: 300, max: 420)
            }
        }
        .toolbar {
            if model.view?.canGoBack == true {
                ToolbarItem(placement: .navigation) {
                    Button { model.send(.back) } label: { Label("Back", systemImage: "chevron.backward") }
                }
            }
            if chat.drawer != nil {
                ToolbarItem(placement: .primaryAction) {
                    ChatDrawerToggle(open: chat.drawerOpen) { model.send(.toggleChatDrawer) }
                }
            }
            // A thread's toolbar has its own Terminal button, with the running count.
            if !terminalInToolbar {
                ToolbarItem(placement: .primaryAction) {
                    if let panel = model.view?.terminalPanel {
                        TerminalToggle(panel: panel) { model.send(.toggleTerminalPanel) }
                    }
                }
            }
            ConnectionToolbarItem(connection: model.view?.connection)
        }
        .background(Tokens.Colors.surface)
    }

    private var terminalInToolbar: Bool {
        chat.toolbar.secondary.contains { $0.intent == .toggleTerminalPanel }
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
    /// What the open issue's keys and its Status menu share (the toolbar is drawn from here).
    @StateObject private var issueKeys = IssueDetailKeys()

    /// The route toolbar: the screen's own, or an open issue's, which rides on the Issues view.
    private func routeToolbar(_ view: AppView) -> RouteToolbarView? {
        if let toolbar = view.toolbar { return toolbar.forThisDevice() }
        if case let .issues(issues) = view.screen, issues.detail != nil { return issues.toolbar }
        return nil
    }

    private func statusMenu(_ view: AppView) -> AnyView? {
        guard case let .issues(issues) = view.screen, let detail = issues.detail else { return nil }
        return AnyView(IssueStatusMenu(
            menu: detail.statusMenu, send: { model.send(.issues(input: $0)) }, keys: issueKeys
        ))
    }

    var body: some View {
        NavigationStack {
            Group {
                if let view = model.view {
                    let toolbar = routeToolbar(view)
                    VStack(spacing: 0) {
                        if view.problem != nil || view.connection.banner != nil {
                            ConnectionBannerView(
                                problem: view.problem, connection: view.connection, send: model.send
                            )
                            .otPadding([.horizontal, .top], .lg)
                        }
                        ScreenContent(screen: view.screen, send: model.send, online: view.connection.online)
                            .environmentObject(issueKeys)
                    }
                    #if os(macOS)
                    // The toolbar's breadcrumb already names the route; a title beside it repeats it.
                    .navigationTitle(toolbar?.breadcrumb == nil ? view.title : "")
                    #else
                    .navigationTitle(toolbar?.breadcrumb?.current ?? view.title)
                    #endif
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
                        if let toolbar {
                            RouteToolbarContent(toolbar: toolbar, send: model.send, extra: statusMenu(view))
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
        // The list is a page of its own and a thread opens on its own screen (Back returns).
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
