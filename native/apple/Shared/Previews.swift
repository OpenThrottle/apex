// Xcode Previews over the in-memory demo daemon. They need the package: open native/Package.swift
// in Xcode after `cargo build -p ot-ffi`. `cargo xtask apple-app` compiles this file too, harmlessly.

import SwiftUI

private struct DemoPreview: View {
    @StateObject private var model: AppModel

    init(tab: Tab, script: [String] = []) {
        _model = StateObject(wrappedValue: AppModel(
            source: .demo(linesPerSecond: 60, autostart: true, onboarding: nil), startTab: tab, script: script
        ))
    }

    var body: some View {
        AppShell(model: model)
    }
}

#Preview("Plans") { DemoPreview(tab: .plans) }
#Preview("Plan detail") { DemoPreview(tab: .plans, script: ["plan"]) }
#Preview("Live run") { DemoPreview(tab: .plans, script: ["plan", "run"]) }
#Preview("Search") { DemoPreview(tab: .search, script: ["query:rust"]) }
#Preview("Settings") { DemoPreview(tab: .settings) }
