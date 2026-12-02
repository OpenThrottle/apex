// The menu-bar status item's menu (ADR-12): daemon health, "Claude Code not found" when the daemon
// cannot find it (D6), then Open, Restart and Quit.

#if os(macOS)
import AppKit
import SwiftUI

struct MenuBarContent: View {
    @ObservedObject var model: AppModel
    @ObservedObject var daemon: DaemonService
    @ObservedObject var claudeCode: ClaudeCodeWatch
    let openApp: () -> Void

    var health: DaemonHealth {
        .resolve(registration: daemon.registration, connection: model.view?.connection.status)
    }

    var body: some View {
        Text(health.label)
        if case let .failed(message) = daemon.registration {
            Text(message)
        }
        Divider()
        if health == .needsApproval {
            Button("Open Login Items Settings…") { daemon.openLoginItems() }
        }
        if case .missing = claudeCode.state {
            Button("Claude Code not found") { claudeCode.explain { daemon.restart() } }
        }
        Button("Open OpenThrottle", action: openApp)
        Button("Restart Daemon") { daemon.restart() }
        Divider()
        Button("Quit OpenThrottle") { NSApplication.shared.terminate(nil) }
            .keyboardShortcut("q")
    }
}
#endif
