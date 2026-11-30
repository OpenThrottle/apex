// Settings: connection, search, cache and paired devices, as a grouped Form.

import SwiftUI

struct SettingsScreen: View {
    let view: SettingsView
    let send: (Intent) -> Void

    var body: some View {
        Form {
            Section("Connection") {
                LabeledContent("Status") {
                    HStack(spacing: Tokens.Space.xs + 2) {
                        Circle().fill(view.connectionTone.color).frame(width: 8, height: 8)
                        Text(view.connectionLabel)
                    }
                }
                if let detail = view.connectionDetail { LabeledContent("Detail", value: detail) }
                LabeledContent("Socket") {
                    Text(view.socketPath).textSelection(.enabled).multilineTextAlignment(.trailing)
                }
                LabeledContent("Latency", value: view.latencyMs.map { "\($0) ms" } ?? "n/a")
                Button("Refresh") { send(.refresh) }
            }
            Section("Search") {
                LabeledContent("Mode", value: view.searchMode ?? "n/a")
                if let note = view.searchNote {
                    Text(note).font(.otCaption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            Section("Offline cache") {
                LabeledContent("Path") {
                    Text(view.cachePath ?? "Not configured")
                        .textSelection(.enabled).multilineTextAlignment(.trailing)
                }
                LabeledContent(
                    "Saved", value: view.cacheSavedAtMs.map(formatDate(ms:)) ?? "Never"
                )
            }
            Section("Paired devices") {
                if view.devices.isEmpty {
                    Text(view.devicesEmptyMessage).foregroundStyle(Tokens.Colors.textMuted)
                } else {
                    ForEach(view.devices, id: \.id) { device in
                        LabeledContent(
                            device.name,
                            value: device.lastSeenMs.map { "Seen \(formatDate(ms: $0))" } ?? "Never seen"
                        )
                    }
                }
            }
        }
        .font(.otBody)
        .formStyle(.grouped)
    }
}
