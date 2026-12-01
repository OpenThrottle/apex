// The SwiftUI app entry point, shared by macOS and iOS.

import SwiftUI

@main
struct OpenThrottleApp: App {
    #if os(macOS)
    @StateObject private var model = AppModel(
        source: .fromEnvironment(), startTab: AppModel.Source.startTabFromEnvironment()
    )
    @StateObject private var daemon = DaemonService()
    @Environment(\.openWindow) private var openWindow
    /// The text size (⌘+ / ⌘− / ⌘0), as a percentage; app-core's `TextScale` owns the steps.
    @AppStorage("textScalePercent") private var textScalePercent = 100
    #endif

    var body: some Scene {
        WindowGroup("OpenThrottle", id: "main") {
            #if os(macOS)
            AppShell(model: model)
                .environment(\.otTextScale, CGFloat(textScaleFactor(scale: textScale)))
                .background { TextSizeEqualsShortcut { step(textScaleIncreased) } }
                .frame(minWidth: 720, minHeight: 520)
                .task { daemon.registerIfNeeded() }
            #else
            // The phone pairs with a daemon first (ADR-10), then shows the app.
            PhoneRoot()
            #endif
        }
        #if os(macOS)
        .defaultSize(width: 1000, height: 720)
        .commands {
            CommandGroup(after: .newItem) {
                Button("New Chat") { model.send(.selectChat(chatId: nil)) }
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
            MenuBarContent(model: model, daemon: daemon) {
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
