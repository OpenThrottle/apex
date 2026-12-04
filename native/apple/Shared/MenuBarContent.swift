// The menu-bar status item's menu (ADR-12): daemon health, quick actions (New Thread, New
// Repository, New Scheduled Run), "Claude Code not found" when the daemon cannot find it (D6), then
// Open, Restart and Quit. At most ten items, dividers aside, so it stays a glance.

#if os(macOS)
import AppKit
import SwiftUI

struct MenuBarContent: View {
    let model: AppModel
    @ObservedObject var chrome: AppChrome
    @ObservedObject var daemon: DaemonService
    @ObservedObject var claudeCode: ClaudeCodeWatch

    var health: DaemonHealth {
        .resolve(registration: daemon.registration, connection: chrome.state.connection)
    }

    /// The quick actions that change something need the daemon, as the same buttons in the window do.
    private var offlineReason: String? {
        chrome.state.online ? nil : "Offline: reconnect to the daemon to make changes"
    }

    var body: some View {
        Text(health.label)
        if case let .failed(message) = daemon.registration {
            Text(message)
        }
        Divider()
        Button("New Thread") { act(.selectChat(chatId: nil)) }
            .keyboardShortcut("n")
        Menu("New Repository") {
            Button("Add Folder…") { addRepository(.addFolder) }
            Button("Clone…") { addRepository(.clone) }
            Button("New Project…") { addRepository(.newProject) }
        }
        .disabled(offlineReason != nil)
        .help(offlineReason ?? "")
        // The editor is drawn over the Scheduled tab, which carries the list beside it.
        Button("New Scheduled Run…") { act(.openTab(tab: .scheduled), .openScheduleEditor(scheduleId: nil)) }
            .disabled(offlineReason != nil)
            .help(offlineReason ?? "")
        Divider()
        if health == .needsApproval {
            Button("Open Login Items Settings…") { daemon.openLoginItems() }
        }
        if case .missing = claudeCode.state {
            Button("Claude Code not found") { claudeCode.explain { daemon.restart() } }
        }
        Button("Open OpenThrottle") { model.showWindow() }
        Button("Restart Daemon") { daemon.restart() }
        Divider()
        Button("Quit OpenThrottle") { NSApplication.shared.terminate(nil) }
            .keyboardShortcut("q")
    }

    /// Every quick action shows the window first, so its result is on screen.
    private func act(_ intents: Intent...) {
        model.showWindow()
        intents.forEach(model.send)
    }

    /// An add flow opens over the repositories list only, so go there first.
    private func addRepository(_ action: AddAction) {
        act(.openTab(tab: .repositories), .addRepository(input: .open(action: action)))
    }
}
#endif
