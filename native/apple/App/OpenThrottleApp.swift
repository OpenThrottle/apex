// The SwiftUI app entry point, shared by macOS and iOS.

import Combine
import SwiftUI

@main
struct OpenThrottleApp: App {
    #if os(macOS)
    /// The first window's size: 1000x720, or `OT_APP_WINDOW_SIZE=1400x900` (screenshots; with
    /// `-ApplePersistenceIgnoreState YES`, since a saved window frame wins).
    private static var startSize: CGSize {
        let parts = (ProcessInfo.processInfo.environment["OT_APP_WINDOW_SIZE"] ?? "").split(separator: "x")
        if parts.count == 2, let width = Double(parts[0]), let height = Double(parts[1]) {
            return CGSize(width: width, height: height)
        }
        return CGSize(width: 1000, height: 720)
    }

    /// The model, held without observing it: the scene reads `model.chrome` instead (see `AppChrome`).
    @StateObject private var holder = ModelHolder()
    private var model: AppModel { holder.model }
    private var daemon: DaemonService { holder.daemon }
    @StateObject private var claudeCode = ClaudeCodeWatch()
    @StateObject private var mcpLaunch = McpFirstLaunch()
    @StateObject private var cliLaunch = CliFirstLaunch()
    /// The text size (⌘+ / ⌘− / ⌘0), as a percentage; app-core's `TextScale` owns the steps.
    @AppStorage("textScalePercent") private var textScalePercent = 100
    #endif

    var body: some Scene {
        #if os(macOS)
        // `Window`, not `WindowGroup`: the app is one window, so opening it again brings that
        // window forward instead of making another.
        Window("OpenThrottle", id: mainWindowID) {
            MainWindow(
                model: model, chrome: model.chrome, daemon: daemon, claudeCode: claudeCode,
                mcpLaunch: mcpLaunch, cliLaunch: cliLaunch
            )
            .environment(\.otTextScale, CGFloat(textScaleFactor(scale: textScale)))
            .background { TextSizeEqualsShortcut { step(textScaleIncreased) } }
        }
        .defaultSize(Self.startSize)
        .commands {
            AppCommands(model: model, chrome: model.chrome)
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

        MenuBarExtra {
            MenuBarContent(model: model, chrome: model.chrome, daemon: daemon, claudeCode: claudeCode)
        } label: {
            MenuBarLabel(model: model, chrome: model.chrome, daemon: daemon)
        }
        #else
        // The phone pairs with a daemon first (ADR-10), then shows the app.
        WindowGroup("OpenThrottle", id: "main") { PhoneRoot() }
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
    #endif
}

#if os(macOS)
/// The main window's scene id.
private let mainWindowID = "main"

/// Owns the model for the app's lifetime. It publishes nothing, so the scene holding it is not
/// evaluated again on every push the model receives.
@MainActor
private final class ModelHolder: ObservableObject {
    let model = AppModel(source: .fromEnvironment(), startTab: AppModel.Source.startTabFromEnvironment())
    /// Here, beside the model and not in a view: it starts the daemon at launch, window or not,
    /// and tells app-core each step, so the banner says "starting" while it is.
    let daemon = DaemonService()
    private var lifecycle: AnyCancellable?

    init() {
        let model = model
        lifecycle = daemon.$lifecycle
            .compactMap { $0 }
            .removeDuplicates()
            .sink { model.daemonLifecycle($0) }
        if let demo = DaemonLifecycle.demoFromEnvironment() { model.daemonLifecycle(demo) }
    }
}

extension DaemonLifecycle {
    /// `OT_DEMO_DAEMON_LIFECYCLE=registering|updating|needs-approval|failed`, for screenshots of
    /// the banner's states: what the app reports when it manages no daemon (an unpackaged run).
    static func demoFromEnvironment() -> DaemonLifecycle? {
        switch ProcessInfo.processInfo.environment["OT_DEMO_DAEMON_LIFECYCLE"] {
        case "registering": .registering
        case "updating": .updating
        case "needs-approval": .needsApproval
        case "failed": .failed(reason: "The login item could not be registered.")
        default: nil
        }
    }
}

/// The main window's content, with the launch tasks keyed on the daemon being online. It observes
/// `chrome`, not the model, so those keys are read again only when the connection changes.
private struct MainWindow: View {
    let model: AppModel
    @ObservedObject var chrome: AppChrome
    @ObservedObject var daemon: DaemonService
    @ObservedObject var claudeCode: ClaudeCodeWatch
    @ObservedObject var mcpLaunch: McpFirstLaunch
    @ObservedObject var cliLaunch: CliFirstLaunch

    var body: some View {
        AppShell(model: model)
            .otAppearance()
            .frame(minWidth: 720, minHeight: 520)
            .environment(\.daemonService, daemon)
            // Repair a stale MCP registration, then offer to connect Claude Code (once ever).
            .task { await mcpLaunch.start() }
            .sheet(isPresented: $mcpLaunch.presenting) { ConnectClaudeCodeSheet(model: mcpLaunch) }
            // Then offer to put ot and ot-mcp on PATH (once ever), when the daemon is up.
            .task(id: chrome.state.online) {
                if chrome.state.online { await cliLaunch.start(after: mcpLaunch) }
            }
            .sheet(isPresented: $cliLaunch.presenting) { LinkCommandLineToolsSheet(model: cliLaunch) }
            // Look again whenever the daemon comes up, which a restart or a PATH change causes.
            .task(id: chrome.state.online) {
                if chrome.state.online { await claudeCode.refresh() }
            }
    }
}

/// New Thread, Close, the Go menu and the View menu's sidebar, details and terminal items.
private struct AppCommands: Commands {
    let model: AppModel
    @ObservedObject var chrome: AppChrome

    var body: some Commands {
        // In place of File › New Window, which also takes ⌘N: the app is one window.
        CommandGroup(replacing: .newItem) {
            Button("New Thread") { model.send(.selectChat(chatId: nil)) }
                .keyboardShortcut("n", modifiers: .command)
                .disabled(chrome.state.tab != .chats)
        }
        CommandMenu("Go") {
            // ⌘[ and ⌘], never ⌘← / ⌘→: a menu key equivalent would take those from text
            // fields, where they move the caret. The shell handles the arrows (`HistoryKeys`).
            Button("Back") { model.send(.historyBack) }
                .keyboardShortcut("[", modifiers: .command)
                .disabled(!chrome.state.canGoHistoryBack)
            Button("Forward") { model.send(.historyForward) }
                .keyboardShortcut("]", modifiers: .command)
                .disabled(!chrome.state.canGoForward)
            Divider()
            Button("Open Commander…") { model.send(.toggleCommander) }
                .keyboardShortcut("k", modifiers: .command)
        }
        // ⌘B, in place of the system's ⌃⌘S item, and ⌘I. The fields here are plain text, so
        // they are never bold or italic in them.
        CommandGroup(replacing: .sidebar) {
            Button(chrome.state.sidebarHidden ? "Show Sidebar" : "Hide Sidebar") {
                model.send(.toggleSidebar)
            }
            .keyboardShortcut("b", modifiers: .command)
            Button(chrome.state.threadDrawerOpen ? "Hide Session Details" : "Show Session Details") {
                model.send(.toggleChatDrawer)
            }
            .keyboardShortcut("i", modifiers: .command)
            .disabled(!chrome.state.threadHasDrawer)
            // ⌘J shows or hides the terminal panel; the terminals keep running while it is hidden.
            Button("Toggle Terminal") {
                model.send(.toggleTerminalPanel)
            }
            .keyboardShortcut("j", modifiers: .command)
            // A new shell from anywhere, where "current" points (plan 74423800, decision 9).
            Button("New Terminal") { model.send(.newTerminal) }
                .keyboardShortcut("`", modifiers: [.control, .shift])
            // ⌘⇧[ and ⌘⇧] step through the terminal tabs (decision 12); ⌘[ and ⌘] stay Back
            // and Forward.
            Button("Previous Terminal") { model.send(.stepTerminal(direction: .previous)) }
                .keyboardShortcut("[", modifiers: [.command, .shift])
            Button("Next Terminal") { model.send(.stepTerminal(direction: .next)) }
                .keyboardShortcut("]", modifiers: [.command, .shift])
        }
        // ⌘W closes the focused terminal's tab while a terminal has the keyboard, else the window
        // as before (decision 10).
        CommandGroup(replacing: .saveItem) {
            Button("Close") {
                let window = NSApp.keyWindow
                if window?.firstResponder is OTTerminalResponder {
                    model.send(.closeFocusedTerminal)
                } else {
                    window?.performClose(nil)
                }
            }
            .keyboardShortcut("w", modifiers: .command)
        }
    }
}

/// The menu-bar status item's image: the logo, or a warning symbol when the daemon needs attention.
/// The status item is there for as long as the app runs, window or not, so it is also what answers
/// `AppModel.showWindow`.
private struct MenuBarLabel: View {
    let model: AppModel
    @ObservedObject var chrome: AppChrome
    @ObservedObject var daemon: DaemonService
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        icon.onReceive(model.windowRequests) {
            NSApplication.shared.activate(ignoringOtherApps: true)
            // A `Window` scene: this brings the window forward, and opens it only when it is closed.
            openWindow(id: mainWindowID)
        }
    }

    @ViewBuilder private var icon: some View {
        switch DaemonHealth.resolve(registration: daemon.registration, connection: chrome.state.connection).icon {
        case .logo: Image("MenuBarIcon")
        case let .symbol(name): Image(systemName: name)
        }
    }
}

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
