// The SwiftUI app entry point, shared by macOS and iOS.

import SwiftUI

@main
struct OpenThrottleApp: App {
    #if os(macOS)
    @StateObject private var model = AppModel(
        source: .fromEnvironment(), startTab: AppModel.Source.startTabFromEnvironment()
    )
    @StateObject private var daemon = DaemonService()
    @StateObject private var claudeCode = ClaudeCodeWatch()
    @StateObject private var mcpLaunch = McpFirstLaunch()
    @StateObject private var cliLaunch = CliFirstLaunch()
    @Environment(\.openWindow) private var openWindow
    /// The text size (⌘+ / ⌘− / ⌘0), as a percentage; app-core's `TextScale` owns the steps.
    @AppStorage("textScalePercent") private var textScalePercent = 100
    #endif

    var body: some Scene {
        WindowGroup("OpenThrottle", id: "main") {
            #if os(macOS)
            AppShell(model: model)
                .otAppearance()
                .environment(\.otTextScale, CGFloat(textScaleFactor(scale: textScale)))
                .background { TextSizeEqualsShortcut { step(textScaleIncreased) } }
                .frame(minWidth: 720, minHeight: 520)
                .environment(\.daemonService, daemon)
                .task { daemon.registerIfNeeded() }
                // Register the agent again if launchd never starts it (the first launch after an update).
                // `healRound` is in the id because this task can start before the one above arms the
                // retries; without it the watch would find nothing to do and never run again.
                .task(id: DaemonWatchKey(
                    online: model.view?.connection.status == .online, round: daemon.healRound
                )) {
                    await daemon.watch(online: model.view?.connection.status == .online)
                }
                // Repair a stale MCP registration, then offer to connect Claude Code (once ever).
                .task { await mcpLaunch.start() }
                .sheet(isPresented: $mcpLaunch.presenting) { ConnectClaudeCodeSheet(model: mcpLaunch) }
                // Then offer to put ot and ot-mcp on PATH (once ever), when the daemon is up.
                .task(id: model.view?.connection.status == .online) {
                    if model.view?.connection.status == .online { await cliLaunch.start(after: mcpLaunch) }
                }
                .sheet(isPresented: $cliLaunch.presenting) { LinkCommandLineToolsSheet(model: cliLaunch) }
                // Look again whenever the daemon comes up, which a restart or a PATH change causes.
                .task(id: model.view?.connection.status == .online) {
                    if model.view?.connection.status == .online { await claudeCode.refresh() }
                }
            #else
            // The phone pairs with a daemon first (ADR-10), then shows the app.
            PhoneRoot()
            #endif
        }
        #if os(macOS)
        .defaultSize(width: 1000, height: 720)
        .commands {
            // In place of File › New Window, which also takes ⌘N: the app is one window.
            CommandGroup(replacing: .newItem) {
                Button("New Thread") { model.send(.selectChat(chatId: nil)) }
                    .keyboardShortcut("n", modifiers: .command)
                    .disabled(model.view?.tab != .chats)
            }
            CommandMenu("Go") {
                // ⌘[ and ⌘], never ⌘← / ⌘→: a menu key equivalent would take those from text
                // fields, where they move the caret. The shell handles the arrows (`HistoryKeys`).
                Button("Back") { model.send(.historyBack) }
                    .keyboardShortcut("[", modifiers: .command)
                    .disabled(!(model.view?.canGoHistoryBack ?? false))
                Button("Forward") { model.send(.historyForward) }
                    .keyboardShortcut("]", modifiers: .command)
                    .disabled(!(model.view?.canGoForward ?? false))
                Divider()
                Button("Open Commander…") { model.send(.toggleCommander) }
                    .keyboardShortcut("k", modifiers: .command)
            }
            // ⌘B, in place of the system's ⌃⌘S item, and ⌘I. The fields here are plain text, so
            // they are never bold or italic in them.
            CommandGroup(replacing: .sidebar) {
                Button(model.view?.sidebarHidden == true ? "Show Sidebar" : "Hide Sidebar") {
                    model.send(.toggleSidebar)
                }
                .keyboardShortcut("b", modifiers: .command)
                Button(threadOnScreen?.drawerOpen == true ? "Hide Session Details" : "Show Session Details") {
                    model.send(.toggleChatDrawer)
                }
                .keyboardShortcut("i", modifiers: .command)
                .disabled(threadOnScreen?.drawer == nil)
                // ⌘J shows or hides the terminal panel; the terminals keep running while it is hidden.
                Button("Toggle Terminal") {
                    model.send(.toggleTerminalPanel)
                }
                .keyboardShortcut("j", modifiers: .command)
            }
            CommandGroup(after: .toolbar) {
                Button("Increase Text Size") { step(textScaleIncreased) }
                    .keyboardShortcut("+", modifiers: .command)
                    .disabled(!textScaleCanIncrease(scale: textScale))
                Button("Decrease Text Size") { step(textScaleDecreased) }
                    .keyboardShortcut("-", modifiers: .command)
                    .disabled(!textScaleCanDecrease(scale: textScale))
                Button("Actual Size") { textScalePercent = Int(textScaleDefault().percent) }
                    .keyboardShortcut("0", modifiers: .command)
                    .disabled(textScale == textScaleDefault())
                Divider()
            }
        }
        #endif

        #if os(macOS)
        MenuBarExtra("OpenThrottle", systemImage: menuBarSymbol) {
            MenuBarContent(model: model, daemon: daemon, claudeCode: claudeCode) {
                NSApplication.shared.activate(ignoringOtherApps: true)
                openWindow(id: "main")
            }
        }
        #endif
    }

    #if os(macOS)
    /// The stored text size, snapped onto the ladder (a value from another version may be off it).
    private var textScale: TextScale {
        textScaleFromPercent(percent: Int64(textScalePercent))
    }

    private func step(_ next: (TextScale) -> TextScale) {
        textScalePercent = Int(next(textScale).percent)
    }

    /// The thread beside the list or open on its own: the one ⌘I shows or hides details for.
    private var threadOnScreen: ChatView? {
        switch model.view?.screen {
        case let .chatList(_, selected): selected
        case let .chat(view, _): view
        default: nil
        }
    }

    private var menuBarSymbol: String {
        DaemonHealth.resolve(
            registration: daemon.registration, connection: model.view?.connection.status
        ).symbol
    }
    #endif
}

#if os(macOS)
/// ⌘= as a second shortcut for Increase Text Size. The menu item carries ⌘+ (⌘⇧= on a US
/// keyboard), and a menu item holds one shortcut, so this invisible button takes the unshifted
/// key the way browsers accept both.
private struct TextSizeEqualsShortcut: View {
    let action: () -> Void

    var body: some View {
        Button("Increase Text Size", action: action)
            .keyboardShortcut("=", modifiers: .command)
            .opacity(0)
            .frame(width: 0, height: 0)
            .accessibilityHidden(true)
    }
}
#endif
