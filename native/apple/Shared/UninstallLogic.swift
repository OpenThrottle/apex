// The pure half of Settings → Uninstall OpenThrottle…: reading `ot uninstall --json` and turning it
// into the checklist the result sheet shows. No AppKit and no SwiftUI, so `cargo xtask swift-smoke`
// compiles it and checks it (`native/smoke/main.swift`). The flow itself is `UninstallFlow.swift`.
//
// The contract is `applications/cli/src/uninstall.rs`: exit 0 done, 1 a step failed, 77 only the
// links need an administrator (every other step is done), 78 refused (the app passes `--app`, so
// it never sees that one).

import Foundation

/// One step of `ot uninstall --json`.
struct OtUninstallStep: Decodable, Equatable {
    let step: String
    let status: String
    let detail: String
    let retry: String?
}

/// `ot uninstall [--dry-run] --json`.
struct OtUninstallReport: Decodable, Equatable {
    let steps: [OtUninstallStep]
    let needsAdmin: Bool
    /// Only with `--dry-run`, and null when the daemon did not answer.
    let liveRuns: Int?
    let liveJobs: Int?
    let exitCode: Int
    let refused: String?
    let warnings: [String]?

    static func parse(_ data: Data) -> OtUninstallReport? {
        try? JSONDecoder().decode(OtUninstallReport.self, from: data)
    }
}

enum UninstallState: Equatable {
    case ok
    /// Nothing to do: it was not there.
    case skipped
    case failed
}

/// One line of the result checklist.
struct UninstallRow: Identifiable, Equatable {
    let id: String
    let label: String
    let state: UninstallState
    let detail: String
    /// The command that retries a failed step, to show and copy.
    let retry: String?

    var stateText: String {
        switch state {
        case .ok: "Done"
        case .skipped: "Nothing to do"
        case .failed: "Failed"
        }
    }
}

enum UninstallLogic {
    static let loginItemId = "login-item"
    static let adminRetry = "ot cli uninstall"

    /// The words for the steps `ot` names.
    static func label(forStep step: String) -> String {
        switch step {
        case "mcp": "Claude Code and Codex connections"
        case "links": "Command-line tools"
        case "daemon": "Background service"
        case "data": "Your data"
        default: step
        }
    }

    /// "3 agent runs and 2 scheduled jobs are live and will be stopped.", or nil when there is
    /// nothing to say: counts the daemon did not give, or both zero.
    static func liveWorkLine(runs: Int?, jobs: Int?) -> String? {
        var parts: [String] = []
        if let runs, runs > 0 { parts.append(runs == 1 ? "1 agent run" : "\(runs) agent runs") }
        if let jobs, jobs > 0 { parts.append(jobs == 1 ? "1 scheduled job" : "\(jobs) scheduled jobs") }
        guard !parts.isEmpty else { return nil }
        let verb = parts.count == 1 && (parts[0].hasPrefix("1 ")) ? "is" : "are"
        return parts.joined(separator: " and ") + " \(verb) live and will be stopped."
    }

    /// Whether to rerun `ot cli uninstall` through the administrator prompt: `ot` said only the
    /// links are left (77), and its report does not disagree.
    static func wantsAdminRerun(status: Int32, report: OtUninstallReport?) -> Bool {
        status == 77 && report?.needsAdmin != false
    }

    /// The `ot` command that retries everything, for a run that gave no report to read.
    static func wholeRetry(deleteData: Bool) -> String {
        deleteData ? "ot uninstall --delete-data" : "ot uninstall"
    }

    /// The login item, then each step `ot` reported. `loginItemFailure` is nil when it was
    /// unregistered (or was not registered). With no report, one failed row says why.
    static func rows(
        loginItemFailure: String?, report: OtUninstallReport?, failure: String, deleteData: Bool
    ) -> [UninstallRow] {
        var rows = [
            UninstallRow(
                id: loginItemId, label: "Login item",
                state: loginItemFailure == nil ? .ok : .failed,
                detail: loginItemFailure ?? "",
                retry: loginItemFailure == nil
                    ? nil : "Turn it off in System Settings > General > Login Items."),
        ]
        guard let report else {
            rows.append(UninstallRow(
                id: "ot", label: "Everything else", state: .failed, detail: failure,
                retry: wholeRetry(deleteData: deleteData)))
            return rows
        }
        if let refused = report.refused {
            rows.append(UninstallRow(
                id: "ot", label: "Everything else", state: .failed, detail: refused,
                retry: wholeRetry(deleteData: deleteData)))
            return rows
        }
        for step in report.steps {
            let state: UninstallState = switch step.status {
            case "ok": .ok
            case "skipped": .skipped
            default: .failed
            }
            rows.append(UninstallRow(
                id: step.step, label: label(forStep: step.step), state: state,
                detail: step.detail, retry: state == .failed ? step.retry : nil))
        }
        return rows
    }

    /// The checklist after the administrator rerun: `failure` is nil when it worked, `""` when the
    /// user cancelled the prompt, else the system's message. Only the links row changes; a failure
    /// keeps its retry command, so a cancelled prompt is a failed step, not an abort.
    static func applyAdminRerun(_ rows: [UninstallRow], failure: String?) -> [UninstallRow] {
        rows.map { row in
            guard row.id == "links" else { return row }
            if failure == nil {
                return UninstallRow(
                    id: row.id, label: row.label, state: .ok,
                    detail: "Removed with administrator rights.", retry: nil)
            }
            let why = (failure ?? "").isEmpty ? "The administrator prompt was cancelled." : (failure ?? "")
            return UninstallRow(
                id: row.id, label: row.label, state: .failed, detail: why,
                retry: row.retry ?? adminRetry)
        }
    }

    static func allDone(_ rows: [UninstallRow]) -> Bool {
        !rows.contains { $0.state == .failed }
    }
}
