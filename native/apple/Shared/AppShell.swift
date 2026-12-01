// The app shell: a sidebar on macOS, tabs on iOS. Navigation is driven by the model: the shell
// renders `view.screen` and turns taps into intents (open tab, back). It owns no NavigationStack
// path, so there is no second source of truth to drift from app-core's `can_go_back`.

import SwiftUI

struct AppShell: View {
    @ObservedObject var model: AppModel
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif

    var body: some View {
        CommanderHost(commander: model.view?.commander, send: model.send) {
            #if os(macOS)
            MacShell(model: model)
                .onAppear { model.send(.setWidthClass(width: .wide)) }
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
            #endif
        }
    }
}

extension Tab {
    var label: String {
        switch self {
        case .plans: "Plans"
        case .chats: "Chats"
        case .projects: "Projects"
        case .repositories: "Repositories"
        case .search: "Search"
        case .settings: "Settings"
        }
    }

    var icon: String {
        switch self {
        case .plans: "list.bullet.rectangle"
        case .chats: "bubble.left.and.bubble.right"
        case .projects: "folder"
        case .repositories: "externaldrive.connected.to.line.below"
        case .search: "magnifyingglass"
        case .settings: "gearshape"
        }
    }

    static let all: [Tab] = [.plans, .chats, .projects, .repositories, .search, .settings]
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

    private var tabs: some View {
        List(Tab.all, id: \.self, selection: Binding<Tab?>(
            get: { model.view?.tab ?? .plans },
            set: { if let tab = $0 { model.send(.openTab(tab: tab)) } }
        )) { tab in
            // The sidebar's system font ignores the user's text size; the token font follows it,
            // and the symbol follows the font. The system label spacing does not grow with it.
            HStack(spacing: Tokens.Space.sm) {
                Image(systemName: tab.icon)
                Text(tab.label)
            }
            .otFont(.body)
            .accessibilityElement(children: .combine)
        }
        .navigationSplitViewColumnWidth(min: 160, ideal: 190, max: 260)
    }

    var body: some View {
        if let chats {
            // Chats get a column of their own: tabs, then the chat list, then the conversation.
            NavigationSplitView {
                tabs
            } content: {
                ChatListScreen(view: chats.list, send: model.send, wide: true)
                    .navigationSplitViewColumnWidth(min: 240, ideal: 290, max: 400)
            } detail: {
                ChatDetail(model: model, list: chats.list, chat: chats.selected)
            }
        } else {
            NavigationSplitView {
                tabs
            } detail: {
                ScreenContainer(model: model)
            }
        }
    }
}

/// The conversation column: the open chat, or a prompt to pick or start one.
private struct ChatDetail: View {
    @ObservedObject var model: AppModel
    let list: ChatListView
    let chat: ChatView?

    /// Open only when a chat with a drawer is shown; the setter toggles only on a real change.
    private var drawerOpen: Binding<Bool> {
        guard let chat, chat.drawer != nil else { return .constant(false) }
        return chat.drawerBinding(send: model.send)
    }

    var body: some View {
        VStack(spacing: 0) {
            if list.stale, let connection = model.view?.connection {
                Banner(
                    text: connection.online
                        ? "Showing cached data. It has not been refreshed yet."
                        : "Showing cached data. The daemon is unreachable.",
                    tone: .warning
                )
                .padding([.horizontal, .top], Tokens.Space.lg)
            }
            if let chat {
                ChatScreen(view: chat, send: model.send, online: model.view?.connection.online ?? true)
            } else {
                EmptyState(icon: "bubble.left.and.bubble.right", text: "Select a chat, or start a new one.")
                    .frame(maxHeight: .infinity)
            }
        }
        .navigationTitle(chat?.title ?? "Chats")
        .inspector(isPresented: drawerOpen) {
            if let drawer = chat?.drawer {
                ChatDrawer(view: drawer)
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
                if let connection = model.view?.connection { ConnectionPill(connection: connection) }
            }
        }
        .background(Tokens.Colors.surface)
    }
}
#else
private struct PhoneShell: View {
    @ObservedObject var model: AppModel

    var body: some View {
        TabView(selection: model.tab) {
            ForEach(Tab.all, id: \.self) { tab in
                // One screen exists at a time; the other tabs are empty until selected.
                Group {
                    if model.view?.tab == tab {
                        ScreenContainer(model: model)
                    } else {
                        Color.clear
                    }
                }
                .tabItem { Label(tab.label, systemImage: tab.icon) }
                .tag(tab)
            }
        }
        .tint(Tokens.Colors.toneActive)
    }
}
#endif

/// Title, back button, connection pill and stale banner around the current screen.
struct ScreenContainer: View {
    @ObservedObject var model: AppModel

    var body: some View {
        NavigationStack {
            Group {
                if let view = model.view {
                    VStack(spacing: 0) {
                        if view.screen.stale {
                            Banner(
                                text: view.connection.online
                                    ? "Showing cached data. It has not been refreshed yet."
                                    : "Showing cached data. The daemon is unreachable.",
                                tone: .warning
                            )
                                .padding([.horizontal, .top], Tokens.Space.lg)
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
                        #endif
                        ToolbarItem(placement: .primaryAction) {
                            ConnectionPill(connection: view.connection)
                        }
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

struct ConnectionPill: View {
    let connection: ConnectionView

    var body: some View {
        HStack(spacing: Tokens.Space.xs + 2) {
            Circle().fill(connection.tone.color).frame(width: 7, height: 7)
            Text(connection.label)
                .otFont(.caption, weight: .medium)
                .foregroundStyle(Tokens.Colors.text)
        }
        .padding(.vertical, 3)
        .padding(.horizontal, Tokens.Space.sm + 2)
        .background(connection.tone.color.opacity(0.14), in: Capsule())
        .help(connection.detail ?? connection.label)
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
        case let .search(view): SearchScreen(view: view, send: send)
        case let .settings(view): SettingsScreen(view: view, send: send)
        // The compact layout: the list, and a conversation pushed over it. The Mac shows both side
        // by side in `MacShell`, so these cases serve iOS.
        case let .chatList(view, _): ChatListScreen(view: view, send: send)
        case let .chat(view, _): ChatScreen(view: view, send: send, online: online)
        }
    }
}
