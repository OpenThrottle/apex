// The macOS side of ADR-12: `otd` is a launchd agent the app registers with SMAppService, so it starts
// at login and launchd restarts it after a crash (KeepAlive in the bundled plist). This file only
// registers and reports; whether the daemon is reachable still comes from app-core's connection state.

#if os(macOS)
import Foundation
import ServiceManagement

/// What the menu-bar item shows: registration (this file) combined with the connection (app-core).
enum DaemonHealth: Equatable {
    case connected
    case connecting
    case offline
    case needsApproval
    /// The app runs outside a packaged bundle, so there is no agent to register.
    case notInstalled

    var label: String {
        switch self {
        case .connected: "Daemon running"
        case .connecting: "Connecting to daemon…"
        case .offline: "Daemon offline"
        case .needsApproval: "Approve OpenThrottle in Login Items"
        case .notInstalled: "Daemon not installed"
        }
    }

    var symbol: String {
        switch self {
        case .connected: "gauge.with.dots.needle.67percent"
        case .connecting: "arrow.triangle.2.circlepath"
        case .offline, .notInstalled: "exclamationmark.triangle"
        case .needsApproval: "hand.raised"
        }
    }

    /// Pure, so it can be reasoned about without a launchd: approval and install state win over
    /// the connection, which only matters once the agent is enabled.
    static func resolve(registration: DaemonRegistration, connection: ConnectionStatus?) -> DaemonHealth {
        switch registration {
        case .requiresApproval: return .needsApproval
        case .notFound: return .notInstalled
        case .notRegistered, .enabled, .failed:
            switch connection {
            case .online: return .connected
            case .offline: return .offline
            case .connecting, nil: return registration == .enabled ? .connecting : .offline
            }
        }
    }
}

enum DaemonRegistration: Equatable {
    case notRegistered
    case enabled
    case requiresApproval
    case notFound
    case failed(String)

    init(_ status: SMAppService.Status) {
        switch status {
        case .enabled: self = .enabled
        case .requiresApproval: self = .requiresApproval
        case .notFound: self = .notFound
        default: self = .notRegistered
        }
    }
}

@MainActor
final class DaemonService: ObservableObject {
    /// The plist inside `Contents/Library/LaunchAgents/`; `cargo xtask package-macos` writes it.
    static let plistName = "ai.openthrottle.otd.plist"

    @Published private(set) var registration: DaemonRegistration
    private let service = SMAppService.agent(plistName: DaemonService.plistName)

    init() {
        registration = DaemonRegistration(service.status)
    }

    /// First launch: register the agent once. Later launches find it enabled and do nothing.
    func registerIfNeeded() {
        guard Self.isPackaged else { return }
        guard service.status != .enabled else { return refresh() }
        do {
            try service.register()
        } catch {
            // `register` throws when approval is still pending; the status says so.
            if service.status != .requiresApproval {
                registration = .failed(error.localizedDescription)
                return
            }
        }
        refresh()
    }

    func restart() {
        guard Self.isPackaged else { return }
        Task {
            try? await service.unregister()
            registerIfNeeded()
        }
    }

    func refresh() {
        registration = DaemonRegistration(service.status)
    }

    func openLoginItems() {
        SMAppService.openSystemSettingsLoginItems()
    }

    private static var isPackaged: Bool {
        let plist = Bundle.main.bundleURL
            .appendingPathComponent("Contents/Library/LaunchAgents")
            .appendingPathComponent(plistName)
        return FileManager.default.fileExists(atPath: plist.path)
    }
}
#endif
