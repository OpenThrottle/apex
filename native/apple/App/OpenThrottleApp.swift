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
    #endif

    var body: some Scene {
        WindowGroup("OpenThrottle", id: "main") {
            #if os(macOS)
            AppShell(model: model)
                .frame(minWidth: 720, minHeight: 520)
                .task { daemon.registerIfNeeded() }
            #else
            // The phone pairs with a daemon first (ADR-10), then shows the app.
            PhoneRoot()
            #endif
        }
        #if os(macOS)
        .defaultSize(width: 1000, height: 720)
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
    private var menuBarSymbol: String {
        DaemonHealth.resolve(
            registration: daemon.registration, connection: model.view?.connection.status
        ).symbol
    }
    #endif
}
