// The app shell: a sidebar on macOS, tabs on iOS. Navigation is driven by the model: the shell
// renders `view.screen` and turns taps into intents (open tab, back). It owns no NavigationStack
// path, so there is no second source of truth to drift from app-core's `can_go_back`.

import SwiftUI

struct AppShell: View {
    @ObservedObject var model: AppModel

    var body: some View {
        #if os(macOS)
        MacShell(model: model)
        #else
        PhoneShell(model: model)
        #endif
    }
}

extension Tab {
    var label: String {
        switch self {
        case .plans: "Plans"
        case .search: "Search"
        case .settings: "Settings"
        }
    }

    var icon: String {
        switch self {
        case .plans: "list.bullet.rectangle"
        case .search: "magnifyingglass"
        case .settings: "gearshape"
        }
    }

    static let all: [Tab] = [.plans, .search, .settings]
}

#if os(macOS)
private struct MacShell: View {
    @ObservedObject var model: AppModel

    var body: some View {
        NavigationSplitView {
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
        } detail: {
            ScreenContainer(model: model)
        }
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
                        ScreenContent(screen: view.screen, send: model.send)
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

    var body: some View {
        switch screen {
        case let .plans(view): PlansScreen(view: view, send: send)
        case let .planDetail(view): PlanDetailScreen(view: view, send: send)
        case let .taskDetail(view): TaskDetailScreen(view: view, send: send)
        case let .run(view): RunScreen(view: view, send: send)
        case let .search(view): SearchScreen(view: view, send: send)
        case let .settings(view): SettingsScreen(view: view, send: send)
        }
    }
}
