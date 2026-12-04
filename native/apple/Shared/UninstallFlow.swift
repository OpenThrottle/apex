// Settings → Uninstall OpenThrottle… (macOS, packaged builds only): a confirmation, an optional
// second one for deleting data, the run, and a checklist. The Rust CLI owns every rule (`ot
// uninstall`, `applications/cli/src/uninstall.rs`); this file unregisters the login item (only the
// app can), runs the bundled `ot` with `--json` like the command-line tools rows, reruns the links
// step through the administrator prompt on exit 77, and reads the result with `UninstallLogic`.

#if os(macOS)
import AppKit
import SwiftUI

// MARK: - The daemon service, from the environment

private struct DaemonServiceKey: EnvironmentKey {
    static let defaultValue: DaemonService? = nil
}

extension EnvironmentValues {
    /// The app's `DaemonService`, which Uninstall needs to unregister the login item.
    var daemonService: DaemonService? {
        get { self[DaemonServiceKey.self] }
        set { self[DaemonServiceKey.self] = newValue }
    }
}

// MARK: - The model

@MainActor
final class UninstallModel: ObservableObject {
    enum Phase { case confirm, confirmDelete, running, result }

    @Published private(set) var phase = Phase.confirm
    @Published var deleteData = false
    /// "3 agent runs … will be stopped.", once the dry run answered with something to say.
    @Published private(set) var liveWork: String?
    @Published private(set) var rows: [UninstallRow] = []

    /// `ot uninstall --dry-run`: how much live work stopping the daemon ends. Never blocks the
    /// dialog; a failure only leaves the line out.
    func loadLiveWork() async {
        let output = await BundledOt.run(["uninstall", "--dry-run", "--app", "--json"])
        guard let report = OtUninstallReport.parse(output.stdout) else { return }
        liveWork = UninstallLogic.liveWorkLine(runs: report.liveRuns, jobs: report.liveJobs)
    }

    /// "Continue" on the first confirmation.
    func confirm(daemon: DaemonService?) async {
        if deleteData {
            phase = .confirmDelete
        } else {
            await run(daemon: daemon)
        }
    }

    func back() { phase = .confirm }

    func run(daemon: DaemonService?) async {
        phase = .running
        // First, so nothing registers the login item again while the rest runs.
        let loginFailure = await daemon?.unregisterForUninstall()
        var arguments = ["uninstall", "--app"]
        if deleteData { arguments.append("--delete-data") }
        arguments.append("--json")
        let output = await BundledOt.run(arguments)
        let report = OtUninstallReport.parse(output.stdout)
        var rows = UninstallLogic.rows(
            loginItemFailure: loginFailure, report: report, failure: output.failure,
            deleteData: deleteData)
        if UninstallLogic.wantsAdminRerun(status: output.status, report: report) {
            // Only the links are left, and they need an administrator. A cancelled prompt is a
            // failed step with its retry command, not an abort.
            let failure = BundledOt.runAsAdministrator(["cli", "uninstall"])
            rows = UninstallLogic.applyAdminRerun(rows, failure: failure)
        }
        if deleteData, let domain = Bundle.main.bundleIdentifier {
            UserDefaults.standard.removePersistentDomain(forName: domain)
        }
        self.rows = rows
        phase = .result
    }

    /// Reveal the app in Finder, so it can be dragged to the Trash, and quit.
    func revealAndQuit() {
        NSWorkspace.shared.activateFileViewerSelecting([Bundle.main.bundleURL])
        NSApp.terminate(nil)
    }
}

// MARK: - The Settings row

/// General's last section. Packaged builds only: outside a bundle there is nothing installed.
struct UninstallSettingsSection: View {
    let send: (Intent) -> Void
    @State private var presenting = false

    var body: some View {
        if DaemonService.isPackaged {
            Section {
                Button("Uninstall OpenThrottle…") { presenting = true }
                    .sheet(isPresented: $presenting) { UninstallSheet(presenting: $presenting, send: send) }
            }
        }
    }
}

// MARK: - The sheet

struct UninstallSheet: View {
    @Binding var presenting: Bool
    let send: (Intent) -> Void
    @StateObject private var model = UninstallModel()
    @Environment(\.daemonService) private var daemon

    var body: some View {
        UninstallSheetContent(
            model: model,
            cancel: { presenting = false },
            confirm: { Task { await model.confirm(daemon: daemon) } },
            runDeleting: { Task { await model.run(daemon: daemon) } },
            send: send
        )
        .task { await model.loadLiveWork() }
        .interactiveDismissDisabled(model.phase == .running || model.phase == .result)
    }
}

/// The sheet's four phases, with the actions passed in so it can be drawn without a daemon.
struct UninstallSheetContent: View {
    @ObservedObject var model: UninstallModel
    let cancel: () -> Void
    let confirm: () -> Void
    let runDeleting: () -> Void
    let send: (Intent) -> Void

    var body: some View {
        Group {
            switch model.phase {
            case .confirm: confirmation
            case .confirmDelete: deleteConfirmation
            case .running: running
            case .result: result
            }
        }
        .otPadding(.lg)
        .frame(width: 460)
    }

    private var confirmation: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Text("Uninstall OpenThrottle?").otFont(.title)
            Text("This removes:").foregroundStyle(Tokens.Colors.textMuted)
            OTVStack(alignment: .leading, spacing: .xs) {
                bullet("The Claude Code and Codex connections")
                bullet("The ot and ot-mcp command-line links")
                bullet("The login item")
                bullet("The background service")
            }
            if let line = model.liveWork {
                Text(line)
            }
            Toggle("Delete my data", isOn: $model.deleteData)
            Text("Plans, chats and history. Off keeps them for a later install.")
                .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            OTHStack(spacing: .sm) {
                Spacer()
                Button("Cancel", action: cancel).keyboardShortcut(.cancelAction)
                Button(model.deleteData ? "Continue" : "Uninstall", action: confirm)
                    .keyboardShortcut(.defaultAction)
            }
        }
    }

    private func bullet(_ text: String) -> some View {
        OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
            Text("•").foregroundStyle(Tokens.Colors.textMuted)
            Text(text)
        }
    }

    private var deleteConfirmation: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Text("Delete your data?").otFont(.title)
            Text("This permanently deletes your plans, chats and history in ~/.openthrottle/apex. It cannot be undone.")
            Text("Your repositories (~/.openthrottle/repositories) and worktrees (~/.openthrottle/worktrees) are kept.")
                .foregroundStyle(Tokens.Colors.textMuted)
            OTHStack(spacing: .sm) {
                Spacer()
                Button("Back") { model.back() }.keyboardShortcut(.cancelAction)
                Button("Uninstall and Delete Data", role: .destructive, action: runDeleting)
            }
        }
    }

    private var running: some View {
        OTHStack(spacing: .sm) {
            ProgressView().controlSize(.small)
            Text("Uninstalling…")
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var result: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Text(UninstallLogic.allDone(model.rows) ? "OpenThrottle is uninstalled" : "Uninstall needs attention")
                .otFont(.title)
            OTVStack(alignment: .leading, spacing: .sm) {
                ForEach(model.rows) { row in UninstallRowView(row: row, send: send) }
            }
            Text("Drag OpenThrottle to the Trash to finish.")
            OTHStack(spacing: .sm) {
                Spacer()
                Button("Show in Finder and Quit") { model.revealAndQuit() }
                    .keyboardShortcut(.defaultAction).buttonStyle(.borderedProminent)
            }
        }
    }
}

private struct UninstallRowView: View {
    let row: UninstallRow
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
                Image(systemName: symbol).foregroundStyle(tone)
                Text(row.label)
                Spacer()
                Text(row.stateText).foregroundStyle(row.state == .failed ? Tokens.Colors.toneDanger : Tokens.Colors.textMuted)
            }
            if row.state == .failed, !row.detail.isEmpty {
                Text(row.detail).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .textSelection(.enabled)
            }
            if row.state == .failed, let retry = row.retry {
                OTHStack(spacing: .sm) {
                    Text(retry).otFont(.caption).textSelection(.enabled)
                    Button("Copy") { send(.copyText(text: retry, label: "command")) }
                    .controlSize(.small)
                }
            }
        }
    }

    private var symbol: String {
        switch row.state {
        case .ok: "checkmark.circle.fill"
        case .skipped: "minus.circle"
        case .failed: "exclamationmark.triangle.fill"
        }
    }

    private var tone: Color {
        switch row.state {
        case .ok: Tokens.Colors.toneSuccess
        case .skipped: Tokens.Colors.toneNeutral
        case .failed: Tokens.Colors.toneDanger
        }
    }
}
#endif
