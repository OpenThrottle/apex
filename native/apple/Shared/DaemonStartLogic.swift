// The pure half of starting `otd` (OT plan 1859ca43): what the app is doing about the daemon, and
// what to try next while it does not answer. No ServiceManagement and no SwiftUI (only the
// generated bindings), so
// `cargo xtask swift-smoke` compiles it and checks it (`native/smoke/main.swift`). The half that
// talks to launchd is `DaemonService.swift`.

import Foundation

/// What the app is doing about the daemon is a `DaemonLifecycle`, the generated type app-core
/// takes (`AppHandle.daemonLifecycle`), so the banner and the menu bar say the same thing. `nil`
/// is "nothing to say": not a packaged app, or nothing started yet.
extension DaemonLifecycle {
    /// For the log.
    var name: String {
        switch self {
        case .registering: "registering"
        case .updating: "updating"
        case .starting: "starting"
        case .needsApproval: "needsApproval"
        case let .failed(reason): "failed(\(reason))"
        case .running: "running"
        }
    }
}

/// How the start goes on while the daemon does not answer.
enum DaemonStartPlan {
    /// What to do next.
    enum Step: Equatable {
        /// Give launchd this long, looking for the daemon throughout.
        case wait(seconds: Double)
        /// Ask launchd to start the job now. Cheap, and all a daemon stopped earlier needs.
        case kickstart
        /// Unregister the login item and register it again: the only thing that replaces a job
        /// launchd holds against a login-item record macOS has since thrown away.
        case reregister
    }

    /// How long each round waits for an answer before registering again.
    ///
    /// After an update the first register's spawn fails at once (the old build's login-item
    /// record), and macOS throws that record away only when launchd tries the same job a second
    /// time. Registering again before then starts launchd's clock over and gets the old record
    /// back, so a round must outlast the agent's `ThrottleInterval`: 1 s in the bundled plist
    /// (`xtask/src/package.rs`), hence the first two waits (the second for a Mac too busy to
    /// make the first). The third outlasts launchd's default of 10 s, for a job registered
    /// without the key.
    static let waits: [Double] = [1.5, 2.5, 11, 5, 11, 15, 30]
    /// How long a kickstarted daemon gets to answer before the login item is registered again
    /// (which would stop it mid-start).
    static let kickstartWait: Double = 3
    /// How long `launchctl kickstart` itself may take; it blocks on a job that keeps failing.
    static let kickstartLimit: Double = 2
    /// How often to look for the daemon while the user has yet to allow the login item.
    static let approvalPoll: Double = 2

    /// The wait of round `round` (from 0); the last one repeats.
    static func wait(round: Int) -> Double {
        waits[min(max(round, 0), waits.count - 1)]
    }

    /// The steps of round `round`, in order. `registeredThisStart` is whether this start has
    /// registered the login item yet: when it has not (a launch that found it enabled and
    /// current), the daemon is only stopped, and a kickstart is tried before replacing anything.
    static func steps(round: Int, registeredThisStart: Bool) -> [Step] {
        let wait = Step.wait(seconds: wait(round: round))
        return registeredThisStart
            ? [wait, .reregister]
            : [wait, .kickstart, .wait(seconds: kickstartWait), .reregister]
    }

    /// The launchd label of the agent whose plist is `plistName`.
    static func label(plistName: String) -> String {
        plistName.hasSuffix(".plist") ? String(plistName.dropLast(6)) : plistName
    }

    /// The local daemon's socket: `OTD_SOCKET`, else the default under the home folder.
    static func socketPath(environment: [String: String], home: String) -> String {
        environment["OTD_SOCKET"] ?? "\(home)/.openthrottle/apex/otd.sock"
    }
}
