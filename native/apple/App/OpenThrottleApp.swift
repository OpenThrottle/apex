// The SwiftUI app entry point, shared by macOS and iOS.

import SwiftUI

@main
struct OpenThrottleApp: App {
    @StateObject private var model = AppModel(
        source: .fromEnvironment(), startTab: AppModel.Source.startTabFromEnvironment()
    )

    var body: some Scene {
        WindowGroup("OpenThrottle") {
            AppShell(model: model)
                #if os(macOS)
                .frame(minWidth: 720, minHeight: 520)
                #endif
        }
        #if os(macOS)
        .defaultSize(width: 1000, height: 720)
        #endif
    }
}
