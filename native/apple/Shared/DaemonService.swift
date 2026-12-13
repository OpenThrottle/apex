// The macOS side of ADR-12: `otd` is a launchd agent the app registers with SMAppService, so it starts
// at login and launchd restarts it after a crash (KeepAlive in the bundled plist). This file
// registers it, replaces a daemon left over from before an update, and keeps at launchd until the
// daemon answers on its socket (`start`); what to try and when is `DaemonStartLogic.swift`. Whether
// requests go through still comes from app-core's connection state.

#if os(macOS)
import Foundation
import os
import ServiceManagement

/// Every step of registering and healing the agent, readable with
/// `log show --predicate 'subsystem == "ai.openthrottle.apex" AND category == "daemon"'`.
private let daemonLog = Logger(subsystem: "ai.openthrottle.apex", category: "daemon")

/// What the menu-bar item shows: registration (this file) combined with the connection (app-core).
enum DaemonHealth: Equatable {
    case connected
    case connecting
    /// The daemon has not answered yet and is expected to: the banner's "Starting OpenThrottle…".
    case starting
    case offline
    case needsApproval
    /// The app runs outside a packaged bundle, so there is no agent to register.
    case notInstalled

    var label: String {
        switch self {
        // The connection's own words, as the window's status line says them.
        case .connected: connectionStatusLabel(status: .online)
        case .connecting: connectionStatusLabel(status: .connecting)
        case .starting: connectionStatusLabel(status: .starting)
        case .offline: connectionStatusLabel(status: .offline)
        case .needsApproval: "Approve OpenThrottle in Login Items"
        case .notInstalled: "Daemon not installed"
        }
    }

    /// The status item's image: the logo while all is well or on its way, and a distinct symbol
    /// when something needs the user, so a problem shows at a glance.
    var icon: MenuBarIcon {
        switch self {
        case .connected, .connecting, .starting: .logo
        case .offline, .notInstalled: .symbol("exclamationmark.triangle")
        case .needsApproval: .symbol("hand.raised")
        }
    }

    /// Pure, so it can be reasoned about without a launchd: approval and install state win over
    /// the connection. The connection is app-core's, the one the banner draws, so the menu bar,
    /// the toolbar and the banner never tell different stories: "starting" here is "starting"
    /// there, and it is "offline" only once app-core says so.
    static func resolve(registration: DaemonRegistration, connection: ConnectionStatus?) -> DaemonHealth {
        switch registration {
        case .requiresApproval: return .needsApproval
        case .notFound: return .notInstalled
        case .notRegistered, .enabled, .failed:
            switch connection {
            case .online: return .connected
            case .offline: return .offline
            case .starting: return .starting
            case .connecting, nil: return .connecting
            }
        }
    }
}

/// What the status item draws. The logo is `MenuBarIcon` in the asset catalog, a template image,
/// so macOS tints it for a light or dark menu bar and for the highlighted item.
enum MenuBarIcon: Equatable {
    case logo
    case symbol(String)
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

    /// For the log.
    var name: String {
        switch self {
        case .notRegistered: "notRegistered"
        case .enabled: "enabled"
        case .requiresApproval: "requiresApproval"
        case .notFound: "notFound"
        case let .failed(message): "failed(\(message))"
        }
    }
}

@MainActor
final class DaemonService: ObservableObject {
    /// The plist inside `Contents/Library/LaunchAgents/`; `cargo xtask package-macos` writes it.
    /// `OTDaemonAgentPlist` in Info.plist names another one: `cargo xtask daemon-repro` builds a
    /// copy of the app with its own agent, so its runs never touch the installed app's daemon.
    static let plistName = Bundle.main.object(forInfoDictionaryKey: "OTDaemonAgentPlist") as? String
        ?? "ai.openthrottle.otd.plist"

    @Published private(set) var registration: DaemonRegistration
    /// What the app is doing about the daemon; see `start(_:)`.
    @Published private(set) var lifecycle: DaemonLifecycle?
    /// Set when the user starts Uninstall: from then on nothing registers the login item again.
    private(set) var uninstalling = false
    /// The one start in flight. Held here, not by a view: it has to run with no window open, and
    /// a view task is cancelled whenever SwiftUI rebuilds the view it hangs on.
    private var starting: Task<Void, Never>?
    private let service = SMAppService.agent(plistName: DaemonService.plistName)
    private let socket = DaemonStartPlan.socketPath(
        environment: ProcessInfo.processInfo.environment, home: NSHomeDirectory())

    /// Starts the daemon at once: the app's scene builds this object at launch, window or not.
    init() {
        registration = DaemonRegistration(service.status)
        daemonLog.notice("launch: packaged=\(Self.isPackaged) agent=\(Self.plistName, privacy: .public) status=\(self.registration.name, privacy: .public)")
        start(.launch)
    }

    /// `service.status`, logged: each read is a round trip to BackgroundTaskManagement.
    private func readStatus(_ why: String) -> SMAppService.Status {
        let status = service.status
        daemonLog.notice("status (\(why, privacy: .public)): \(DaemonRegistration(status).name, privacy: .public)")
        return status
    }

    private static func name(_ lifecycle: DaemonLifecycle?) -> String {
        lifecycle.map { daemonLifecycleName(lifecycle: $0) } ?? "idle"
    }

    private func set(_ next: DaemonLifecycle?) {
        guard lifecycle != next else { return }
        daemonLog.notice("lifecycle: \(Self.name(self.lifecycle), privacy: .public) -> \(Self.name(next), privacy: .public)")
        lifecycle = next
    }

    private enum Reason {
        case launch
        case restart
        case retry
    }

    /// Menu bar → Restart Daemon, and after a change the daemon only reads at start.
    func restart() {
        start(.restart)
    }

    /// The banner's Try Again: start over without unregistering first, so a daemon that is
    /// slow but on its way is not stopped mid-start. launchd is asked to start the job, and the
    /// login item is registered again only on `DaemonStartPlan`'s schedule.
    func tryAgain() {
        start(.retry)
    }

    /// Bring the daemon up and do not stop until it answers (OT plan 1859ca43). Replaces any
    /// start in flight.
    ///
    /// Registering is not enough to know it runs. After an update BackgroundTaskManagement still
    /// holds the old build's record of the agent (ad hoc signing gives every build a new code
    /// signature), `register` hands launchd a job pinned to that record, and its first spawn
    /// fails. macOS throws the record away seconds later, after which launchd can never start
    /// the job, while `status` reads `.enabled` throughout. So the daemon answering on its socket
    /// is the only proof, and until it does the app nudges launchd and then registers again, on
    /// `DaemonStartPlan`'s schedule.
    private func start(_ reason: Reason) {
        guard Self.isPackaged, !uninstalling else {
            daemonLog.notice("start: skipped, packaged=\(Self.isPackaged) uninstalling=\(self.uninstalling)")
            return
        }
        starting?.cancel()
        starting = Task { [weak self] in
            await self?.run(reason)
        }
    }

    private func run(_ reason: Reason) async {
        var registered = true
        switch reason {
        case .restart:
            daemonLog.notice("start: restart asked for")
            set(.starting)
            await unregister()
            register()
        case .retry:
            daemonLog.notice("start: try again asked for")
            set(.starting)
            refresh()
            registered = false
        case .launch:
            if readStatus("launch") != .enabled {
                // First launch: register the agent once.
                set(.registering)
                register()
            } else if bundledDaemonChanged() {
                // An update copied over the app replaces `Contents/MacOS/otd` on disk, but launchd
                // keeps running the old process: the agent is still enabled, and KeepAlive only
                // relaunches it after a crash. The old daemon then lacks newer methods ("Method
                // not found") and fixes, so restart the agent.
                set(.updating)
                await unregister()
                register()
            } else {
                // The usual launch: the daemon has been running since login.
                set(.starting)
                refresh()
                registered = false
            }
        }
        await untilAnswered(registered: registered)
    }

    /// Look for the daemon, nudging launchd round after round, until it answers, the user has to
    /// allow the login item, or this start is replaced. Reaching the daemon ends it for good, so
    /// one stopped on purpose later (`ot daemon stop`) stays stopped until the next launch or
    /// Restart Daemon.
    private func untilAnswered(registered: Bool) async {
        let began = ContinuousClock.now
        var registered = registered
        var round = 0
        while !Task.isCancelled, !uninstalling {
            for step in DaemonStartPlan.steps(round: round, registeredThisStart: registered) {
                if Task.isCancelled || uninstalling { return }
                if readStatus("round \(round)") == .requiresApproval {
                    await untilApproved()
                    continue
                }
                switch step {
                case let .wait(seconds):
                    if await answers(within: seconds) {
                        let took = ContinuousClock.now - began
                        daemonLog.notice("start: the daemon answered after \(String(describing: took), privacy: .public), round \(round)")
                        refresh()
                        set(.running)
                        return
                    }
                case .kickstart:
                    await kickstart()
                case .reregister:
                    daemonLog.notice("start: no answer in round \(round), registering again")
                    await unregister()
                    register()
                    registered = true
                }
            }
            round += 1
        }
    }

    /// While the login item waits on the user: registering again would only repeat the system's
    /// notification. Returns when it is allowed, or the daemon answers, or the start is replaced.
    private func untilApproved() async {
        set(.needsApproval)
        registration = .requiresApproval
        while !Task.isCancelled, !uninstalling {
            if await answers(within: DaemonStartPlan.approvalPoll) { return }
            if service.status != .requiresApproval {
                daemonLog.notice("start: the login item was allowed")
                set(.starting)
                refresh()
                return
            }
        }
    }

    /// Whether the daemon accepts a connection within `seconds`, looking every 100 ms.
    private func answers(within seconds: Double) async -> Bool {
        let deadline = ContinuousClock.now + .seconds(seconds)
        repeat {
            if Self.accepts(socket: socket) { return true }
            do {
                try await Task.sleep(for: .milliseconds(100))
            } catch {
                return false
            }
        } while ContinuousClock.now < deadline
        return false
    }

    /// Whether something is listening on the Unix socket at `path`. A socket file a dead daemon
    /// left behind refuses the connection.
    nonisolated static func accepts(socket path: String) -> Bool {
        let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { close(fd) }
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8CString)
        let capacity = MemoryLayout.size(ofValue: address.sun_path)
        guard bytes.count <= capacity else { return false }
        withUnsafeMutableBytes(of: &address.sun_path) { buffer in
            for (index, byte) in bytes.enumerated() {
                buffer[index] = UInt8(bitPattern: byte)
            }
        }
        let length = socklen_t(MemoryLayout<sockaddr_un>.size)
        return withUnsafePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, length) == 0 }
        }
    }

    /// `launchctl kickstart`: start the job now if launchd has it and it is not running. What a
    /// daemon stopped with `ot daemon stop` needs (a clean exit, which KeepAlive leaves alone).
    /// Off the main thread and cut short: on a job that keeps failing, launchctl blocks until
    /// the job's `ThrottleInterval` (1 s in the bundled plist, launchd's default 10 s) lets it try.
    private func kickstart() async {
        let target = "gui/\(getuid())/\(DaemonStartPlan.label(plistName: Self.plistName))"
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/launchctl")
        process.arguments = ["kickstart", target]
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        let exited = AsyncStream<Int32> { continuation in
            process.terminationHandler = { finished in
                continuation.yield(finished.terminationStatus)
                continuation.finish()
            }
        }
        do {
            try process.run()
        } catch {
            daemonLog.error("kickstart: could not run launchctl: \(error.localizedDescription, privacy: .public)")
            return
        }
        let limit = Task {
            try? await Task.sleep(for: .seconds(DaemonStartPlan.kickstartLimit))
            if process.isRunning { process.terminate() }
        }
        var status: Int32 = -1
        for await code in exited { status = code }
        limit.cancel()
        daemonLog.notice("kickstart \(target, privacy: .public): exit \(status)")
    }

    private func register() {
        // A start that was replaced, or an uninstall, may land while `unregister` is awaited:
        // registering after it would bring the login item back.
        guard !uninstalling, !Task.isCancelled else {
            daemonLog.notice("register: skipped, the start was cancelled")
            return
        }
        do {
            try service.register()
            daemonLog.notice("register: ok")
        } catch {
            daemonLog.error("register: threw \(error.localizedDescription, privacy: .public)")
            // `register` throws when approval is still pending; the status says so.
            if readStatus("after a failed register") != .requiresApproval {
                registration = .failed(error.localizedDescription)
                set(.failed(reason: error.localizedDescription))
                return
            }
        }
        Self.recordDaemonStamp()
        refresh()
    }

    private func unregister() async {
        do {
            try await service.unregister()
            daemonLog.notice("unregister: ok")
        } catch {
            daemonLog.error("unregister: threw \(error.localizedDescription, privacy: .public)")
        }
    }

    /// Whether the bundled `otd` is not the one last registered. A stamp is missing on the first
    /// launch of a build that predates it, which then restarts too: correct, since that daemon
    /// is old.
    private func bundledDaemonChanged() -> Bool {
        let recorded = UserDefaults.standard.string(forKey: Self.stampKey)
        guard let stamp = Self.bundledDaemonStamp(), stamp != recorded else {
            daemonLog.notice("stamp: unchanged, the running daemon is this build's")
            return false
        }
        daemonLog.notice("stamp: changed from \(recorded ?? "none", privacy: .public) to \(stamp, privacy: .public)")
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

    /// Uninstall's first step: stop anything re-registering the agent, then unregister it. Returns
    /// nil when it worked (or was not registered), else why not.
    func unregisterForUninstall() async -> String? {
        uninstalling = true
        starting?.cancel()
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
        registration = DaemonRegistration(readStatus("refresh"))
    }

    func openLoginItems() {
        SMAppService.openSystemSettingsLoginItems()
    }

    /// For the banner's Copy Diagnostics: the login item and the bundle. What the app is doing
    /// about the daemon is core's "Daemon:" line.
    var diagnostics: String {
        [
            "Login item: \(DaemonRegistration(service.status).name)",
            "Packaged: \(Self.isPackaged)",
            "Agent: \(Self.plistName)",
        ].joined(separator: "\n")
    }

    static var isPackaged: Bool {
        let plist = Bundle.main.bundleURL
            .appendingPathComponent("Contents/Library/LaunchAgents")
            .appendingPathComponent(plistName)
        return FileManager.default.fileExists(atPath: plist.path)
    }
}
#endif
