// What the iOS app shows first: the app itself once this phone is paired (the token is in the
// Keychain), otherwise the pairing screen. `OT_SOURCE=demo|daemon` skips pairing, for screenshots
// and the simulator.

import SwiftUI

#if os(iOS)

struct PhoneRoot: View {
    private enum Mode {
        case pairing
        case paired(StoredPairing)
        case demo
    }

    @State private var mode: Mode = {
        if ProcessInfo.processInfo.environment["OT_SOURCE"] != nil { return .demo }
        if let stored = PairingStore.load() { return .paired(stored) }
        return .pairing
    }()

    var body: some View {
        switch mode {
        case .pairing:
            PairingFlowView(
                deviceName: UIDevice.current.name,
                onPaired: { mode = .paired($0) },
                onDemo: { mode = .demo }
            )
        case let .paired(stored):
            RunningApp(source: .remote(
                addresses: stored.addresses, fingerprint: stored.fingerprint, token: stored.token
            ))
            .environment(\.forgetPairing, {
                PairingStore.delete()
                mode = .pairing
            })
        case .demo:
            RunningApp(source: .fromEnvironment(), startTab: AppModel.Source.startTabFromEnvironment())
                .environment(\.forgetPairing, { mode = .pairing })
        }
    }
}

private struct RunningApp: View {
    @StateObject private var model: AppModel

    init(source: AppModel.Source, startTab: Tab? = nil) {
        _model = StateObject(wrappedValue: AppModel(source: source, startTab: startTab))
    }

    var body: some View {
        // The appearance wraps the shell, not this view: the model it owns survives a palette change.
        AppShell(model: model).otAppearance()
    }
}
#endif

/// What settings calls to make this phone forget its daemon (the Keychain entry), or nil on the Mac.
struct ForgetPairingKey: EnvironmentKey {
    static let defaultValue: (() -> Void)? = nil
}

extension EnvironmentValues {
    var forgetPairing: (() -> Void)? {
        get { self[ForgetPairingKey.self] }
        set { self[ForgetPairingKey.self] = newValue }
    }
}

