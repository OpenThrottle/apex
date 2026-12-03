// The macOS side of ADR-12: `otd` is a launchd agent the app registers with SMAppService, so it starts
// at login and launchd restarts it after a crash (KeepAlive in the bundled plist). This file only
// registers, replaces a daemon left over from before an update, re-registers one launchd failed to
// start, and reports; whether the daemon is reachable still comes from app-core's connection state.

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

/// The id of the task that runs `DaemonService.watch(online:)`: a change in either restarts it.
struct DaemonWatchKey: Equatable {
    let online: Bool
    let round: Int
}

@MainActor
final class DaemonService: ObservableObject {
    /// The plist inside `Contents/Library/LaunchAgents/`; `cargo xtask package-macos` writes it.
    static let plistName = "ai.openthrottle.otd.plist"

    @Published private(set) var registration: DaemonRegistration
    /// Set when the user starts Uninstall: from then on nothing registers the login item again.
    private(set) var uninstalling = false
    /// Re-registrations left to try while the daemon stays unreachable; see `watch(online:)`.
    private var healsLeft = 0
    /// Goes up each time a register or restart arms the re-registrations. It is part of the id of the
    /// task that runs `watch(online:)`, so arming starts a fresh watch whichever of the two ran first,
    /// and again after an earlier watch used its tries up.
    @Published private(set) var healRound = 0
    private let service = SMAppService.agent(plistName: DaemonService.plistName)

    init() {
        registration = DaemonRegistration(service.status)
    }

    /// First launch: register the agent once. Later launches find it enabled and leave it running,
    /// unless the bundled `otd` changed since it was started: see `replacesStaleDaemon`.
    func registerIfNeeded() {
        guard Self.isPackaged, !uninstalling else { return }
        if service.status == .enabled {
            if replacesStaleDaemon() { return }
            return refresh()
        }
        armHeals()
        register()
    }

    private func armHeals() {
        healsLeft = Self.healDelays.count
        healRound += 1
    }

    private func register() {
        do {
            try service.register()
        } catch {
            // `register` throws when approval is still pending; the status says so.
            if service.status != .requiresApproval {
                registration = .failed(error.localizedDescription)
                return
            }
        }
        Self.recordDaemonStamp()
        refresh()
    }

    /// An update copied over the app (a new DMG) replaces `Contents/MacOS/otd` on disk, but launchd
    /// keeps running the old process: the agent is still enabled, and KeepAlive only relaunches it
    /// after a crash. The old daemon then lacks newer methods ("Method not found") and fixes. So when
    /// the bundled binary is not the one last registered, restart the agent once. A stamp is missing
    /// on the first launch of a build that predates it, which then restarts too: correct, since that
    /// daemon is old.
    private func replacesStaleDaemon() -> Bool {
        guard let stamp = Self.bundledDaemonStamp(),
              stamp != UserDefaults.standard.string(forKey: Self.stampKey)
        else { return false }
        // Recorded before restarting, so a failed restart cannot loop.
        UserDefaults.standard.set(stamp, forKey: Self.stampKey)
        restart()
        return true
    }

    private static let stampKey = "daemonBinaryStamp"

    private static func recordDaemonStamp() {
        if let stamp = bundledDaemonStamp() { UserDefaults.standard.set(stamp, forKey: stampKey) }
    }

    /// Identifies the bundled `otd` file: replacing it (any update) changes its inode, and a rebuild
    /// its size or modification time.
    private static func bundledDaemonStamp() -> String? {
        let otd = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/otd").path
        guard let attributes = try? FileManager.default.attributesOfItem(atPath: otd) else { return nil }
        let inode = (attributes[.systemFileNumber] as? NSNumber)?.stringValue ?? "?"
        let size = (attributes[.size] as? NSNumber)?.stringValue ?? "?"
        let modified = (attributes[.modificationDate] as? Date)?.timeIntervalSince1970 ?? 0
        return "\(inode)-\(size)-\(modified)"
    }

    func restart() {
        guard Self.isPackaged, !uninstalling else { return }
        armHeals()
        Task { await reregister() }
    }

    /// Registers again straight after unregistering: `status` can still read `.enabled` just after
    /// `unregister`, so going through `registerIfNeeded` could skip the register.
    private func reregister() async {
        try? await service.unregister()
        guard !uninstalling else { return }
        register()
    }

    /// The waits before each re-registration while the daemon stays unreachable.
    static let healDelays: [Duration] = [.seconds(20), .seconds(40), .seconds(80)]

    /// Run on every change of whether the daemon is reachable and of `healRound` (the caller cancels
    /// it on the next). After a register or restart this launch made, an agent that reads `.enabled`
    /// but never answers is registered again, backing off, a few times at most. The case it exists
    /// for: the first launch
    /// after an update registers while BackgroundTaskManagement still holds the old build's record
    /// (ad hoc signing gives every build a new code signature). launchd pins the job to that record,
    /// which BTM replaces some seconds later, so every respawn fails ("copy_bundle_path … 0x6f") and
    /// only a second register, once BTM has caught up, starts `otd`. Reaching the daemon once disarms
    /// it, so a daemon stopped on purpose later (`ot daemon stop`) stays stopped.
    func watch(online: Bool) async {
        if online {
            healsLeft = 0
            return
        }
        while healsLeft > 0 {
            do {
                try await Task.sleep(for: Self.healDelays[Self.healDelays.count - healsLeft])
            } catch {
                return
            }
            guard !uninstalling, service.status == .enabled else { return }
            healsLeft -= 1
            await reregister()
        }
    }

    /// Uninstall's first step: stop anything re-registering the agent, then unregister it. Returns
    /// nil when it worked (or was not registered), else why not.
    func unregisterForUninstall() async -> String? {
        uninstalling = true
        defer { refresh() }
        switch service.status {
        case .notRegistered, .notFound: return nil
        default: break
        }
        do {
            try await service.unregister()
            return nil
        } catch {
            return error.localizedDescription
        }
    }

    func refresh() {
        registration = DaemonRegistration(service.status)
    }

    func openLoginItems() {
        SMAppService.openSystemSettingsLoginItems()
    }

    static var isPackaged: Bool {
        let plist = Bundle.main.bundleURL
            .appendingPathComponent("Contents/Library/LaunchAgents")
            .appendingPathComponent(plistName)
        return FileManager.default.fileExists(atPath: plist.path)
    }
}
#endif
