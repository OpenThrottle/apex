// Pairing this phone with a daemon (ADR-10): scan the QR code the desktop shows (iOS, with the
// camera), or paste its text, and exchange it for a device token kept in the Keychain. The logic
// (what is valid, what is allowed, the exchange itself) is app-core's `PairFlow`; this view draws
// its `PairView` and forwards edits.

import SwiftUI

@MainActor
final class PairingModel: ObservableObject {
    @Published private(set) var view: PairView
    @Published private(set) var storeError: String?
    private let flow: PairFlow

    init(deviceName: String) {
        flow = PairFlow(deviceName: deviceName)
        view = flow.view()
    }

    func setPayload(_ text: String) { view = flow.setPayload(text: text) }
    func setName(_ name: String) { view = flow.setDeviceName(name: name) }
    func startOver() { view = flow.startOver() }

    /// Run the exchange off the main thread (it blocks until the daemon answers), then hand the
    /// credentials to the Keychain. Calls `done` once they are stored.
    func submit(done: @escaping @MainActor (StoredPairing) -> Void) {
        let flow = flow
        // Show "busy" at once; the blocking call only returns when it is over.
        view = PairView(
            payloadText: view.payloadText, deviceName: view.deviceName, payloadError: nil,
            daemonSummary: view.daemonSummary, canSubmit: false, submitDisabledReason: nil,
            busy: true, error: nil, paired: false
        )
        Task.detached {
            let result = flow.submit()
            let credentials = flow.credentials()
            await MainActor.run {
                self.view = result
                guard result.paired, let credentials else { return }
                let stored = StoredPairing(credentials)
                do {
                    try PairingStore.save(stored)
                    done(stored)
                } catch {
                    self.storeError = "Paired, but the token could not be saved: \(error)"
                }
            }
        }
    }
}

struct PairingFlowView: View {
    @StateObject private var model: PairingModel
    let onPaired: (StoredPairing) -> Void
    var onDemo: (() -> Void)?
    #if os(iOS)
    @State private var scanning = false
    #endif

    init(
        deviceName: String, onPaired: @escaping (StoredPairing) -> Void,
        onDemo: (() -> Void)? = nil
    ) {
        _model = StateObject(wrappedValue: PairingModel(deviceName: deviceName))
        self.onPaired = onPaired
        self.onDemo = onDemo
    }

    var body: some View {
        let view = model.view
        NavigationStack {
            Form {
                Section {
                    Text("On your Mac, open OpenThrottle, go to Settings › Devices and choose Pair a phone. Then scan the QR code, or paste the code it shows.")
                        .otFont(.body)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
                Section("Pairing code") {
                    #if os(iOS)
                    Button {
                        scanning = true
                    } label: {
                        Label("Scan QR code", systemImage: "qrcode.viewfinder")
                    }
                    #endif
                    Button {
                        if let text = Self.pasteboardText() { model.setPayload(text) }
                    } label: {
                        Label("Paste from clipboard", systemImage: "doc.on.clipboard")
                    }
                    TextField(
                        "ot-pair://…",
                        text: Binding(get: { view.payloadText }, set: { model.setPayload($0) }),
                        axis: .vertical
                    )
                    .lineLimit(1...4)
                    .otFont(.mono)
                    .otField()
                    .autocorrectionDisabled()
                    #if os(iOS)
                    .textInputAutocapitalization(.never)
                    #endif
                    if let problem = view.payloadError {
                        Text(problem).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
                    }
                    if let summary = view.daemonSummary {
                        Label(summary, systemImage: "checkmark.shield")
                            .otFont(.caption)
                            .foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                Section("This phone") {
                    TextField(
                        "Name",
                        text: Binding(get: { view.deviceName }, set: { model.setName($0) })
                    )
                    .otField()
                }
                Section {
                    Button {
                        model.submit(done: onPaired)
                    } label: {
                        HStack {
                            Text("Pair")
                            if view.busy { Spacer(); ProgressView() }
                        }
                    }
                    .disabled(!view.canSubmit)
                    if let reason = view.submitDisabledReason, !view.busy {
                        Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                    if let error = view.error ?? model.storeError {
                        Text(error).otFont(.body).foregroundStyle(Tokens.Colors.toneDanger)
                    }
                }
                if let onDemo {
                    Section {
                        Button("Explore with demo data", action: onDemo)
                    }
                }
            }
            .formStyle(.grouped)
            .navigationTitle("Pair with your Mac")
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            .fullScreenCover(isPresented: $scanning) {
                ScannerSheet { code in
                    scanning = false
                    if let code { model.setPayload(code) }
                }
            }
            #endif
        }
    }

    private static func pasteboardText() -> String? {
        #if os(iOS)
        UIPasteboard.general.string
        #else
        NSPasteboard.general.string(forType: .string)
        #endif
    }
}
