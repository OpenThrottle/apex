// The macOS app's side of installing `ot` and `ot-mcp` (plan 9120e913): Settings rows that show and
// change the command-line links (`ot cli`) and the Claude Code and Codex registrations (`ot mcp`),
// and the menu bar's "Claude Code not found" (D6).
//
// All of it runs the bundle's own `Contents/MacOS/ot` with `Process` and parses `--json`; the Rust CLI
// owns every rule (what may be linked, what is left alone). When `ot cli` says the directory needs an
// administrator (exit 77, D7) the same command reruns through an `NSAppleScript` administrator
// prompt. The CLI tools are never offered anywhere but Settings (D9).

#if os(macOS)
import AppKit
import SwiftUI

// MARK: - Running the bundled `ot`

struct OtOutput {
    let status: Int32
    let stdout: Data
    let stderr: String

    /// The message to show for a failed run: its stderr, else a generic line.
    var failure: String {
        let text = stderr.trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? "ot exited with status \(status)." : text
    }
}

enum BundledOt {
    /// `ot` exits with this when the directory needs administrator rights (`cli_tools.rs`).
    static let needsAdmin: Int32 = 77

    static var url: URL {
        Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/ot")
    }

    static var exists: Bool { FileManager.default.isExecutableFile(atPath: url.path) }

    /// Runs `ot <arguments>` off the main thread.
    static func run(_ arguments: [String]) async -> OtOutput {
        await Task.detached(priority: .userInitiated) { runBlocking(arguments) }.value
    }

    private static func runBlocking(_ arguments: [String]) -> OtOutput {
        let process = Process()
        process.executableURL = url
        process.arguments = arguments
        process.standardInput = FileHandle.nullDevice
        let out = Pipe()
        let err = Pipe()
        process.standardOutput = out
        process.standardError = err
        do {
            try process.run()
        } catch {
            return OtOutput(status: -1, stdout: Data(), stderr: error.localizedDescription)
        }
        // Drain stderr on its own so a full pipe never stalls the child while stdout is read.
        var errData = Data()
        let group = DispatchGroup()
        group.enter()
        DispatchQueue.global().async {
            errData = err.fileHandleForReading.readDataToEndOfFile()
            group.leave()
        }
        let outData = out.fileHandleForReading.readDataToEndOfFile()
        group.wait()
        process.waitUntilExit()
        return OtOutput(
            status: process.terminationStatus, stdout: outData,
            stderr: String(decoding: errData, as: UTF8.self))
    }

    /// The single-quoted form of `text`, safe to put in a shell command.
    static func shellQuoted(_ text: String) -> String {
        "'" + text.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }

    /// Reruns `ot <arguments>` through the system administrator prompt. The executable is the
    /// bundle's own `ot` and every argument is quoted; `HOME` is pinned to the user's, which root
    /// would otherwise not share. Returns `nil` on success, else why not (`""` when the user
    /// cancelled).
    @MainActor
    static func runAsAdministrator(_ arguments: [String]) -> String? {
        let words = [url.path] + arguments
        let command = "HOME=" + shellQuoted(NSHomeDirectory()) + " "
            + words.map(shellQuoted).joined(separator: " ")
        let literal = command
            .replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\"", with: "\\\"")
        let script = NSAppleScript(
            source: "do shell script \"\(literal)\" with administrator privileges")
        var failure: NSDictionary?
        // NSAppleScript belongs on the main thread; the password prompt is the system's own window.
        _ = script?.executeAndReturnError(&failure)
        guard let failure else { return script == nil ? "Could not build the administrator request." : nil }
        if (failure[NSAppleScript.errorNumber] as? Int) == -128 { return "" }
        return (failure[NSAppleScript.errorMessage] as? String) ?? "The administrator request failed."
    }
}

// MARK: - `ot cli status --json` and `ot mcp status --json`

struct CliLinkStatus: Decodable, Equatable {
    let name: String
    let dir: String
    let path: String
    let state: String
    let target: String?
    let dirOnPath: Bool
    let shadowedBy: String?
}

/// A shell alias or function that runs instead of `ot` or `ot-mcp`. `message` is `ot`'s own wording
/// (what it is, which file to look in, the fix), shared with `ot doctor`.
struct CliShellShadow: Decodable, Equatable {
    let name: String
    let kind: String
    let file: String?
    let message: String
}

struct CliStatus: Decodable, Equatable {
    /// The names `ot cli install` links.
    static let linkedNames = ["ot", "ot-mcp"]

    let inBundle: Bool
    let bundleDir: String
    let defaultDir: String
    let links: [CliLinkStatus]
    /// Absent from an older `ot`; empty also when the daemon could not say.
    let shellShadows: [CliShellShadow]?

    var shadows: [CliShellShadow] { shellShadows ?? [] }
    var anyInstalled: Bool { links.contains { $0.state == "linked" || $0.state == "stale" } }
    /// Both names are linked into this bundle, in at least one folder.
    var allLinked: Bool {
        Self.linkedNames.allSatisfy { name in
            links.contains { $0.name == name && $0.state == "linked" }
        }
    }
    /// Something is in the way (a file or a link that is not ours): `install` would refuse, so
    /// nothing is offered.
    var blocked: Bool { links.contains { ["foreign", "file", "other"].contains($0.state) } }
}

struct McpClientStatus: Decodable, Equatable, Identifiable {
    let client: String
    let state: String
    let cli: String?
    let command: String?
    let error: String?

    var id: String { client }
    var label: String { client == "claude" ? "Claude Code" : "Codex" }
}

struct McpStatus: Decodable, Equatable {
    let expected: String
    let inBundle: Bool
    let clients: [McpClientStatus]
}

// MARK: - The Settings model

@MainActor
final class CommandLineToolsModel: ObservableObject {
    /// One for the app: the status outlives a visit to Settings, so reopening it within a minute
    /// shows what was read and runs nothing (`ot mcp status` takes about a second and runs the
    /// clients' CLIs, plan f7745a8b).
    static let shared = CommandLineToolsModel()

    @Published private(set) var cli: CliStatus?
    @Published private(set) var mcp: McpStatus?
    @Published private(set) var busy = false
    @Published private(set) var cliError: String?
    @Published private(set) var mcpError: String?
    private var readAt: Date?

    /// How long a status read is shown without reading it again.
    private static let fresh: TimeInterval = 60

    /// Reads the status when the last read is older than a minute (or there is none).
    func refreshIfStale() async {
        if let readAt, Date().timeIntervalSince(readAt) < Self.fresh { return }
        await refresh()
    }

    func refresh() async {
        guard BundledOt.exists else { return }
        readAt = Date()
        async let cliOut = BundledOt.run(["cli", "status", "--json"])
        async let mcpOut = BundledOt.run(["mcp", "status", "--json"])
        let (c, m) = await (cliOut, mcpOut)
        (cli, cliError) = Self.decode(CliStatus.self, c, keeping: cli)
        (mcp, mcpError) = Self.decode(McpStatus.self, m, keeping: mcp)
    }

    private static func decode<T: Decodable>(
        _ type: T.Type, _ output: OtOutput, keeping old: T?
    ) -> (T?, String?) {
        guard output.status == 0 else { return (old, output.failure) }
        do {
            return (try JSONDecoder().decode(type, from: output.stdout), nil)
        } catch {
            return (old, "Could not read the status from ot: \(error.localizedDescription)")
        }
    }

    func installCli() async { await cliAction("install") }
    func uninstallCli() async { await cliAction("uninstall") }

    private func cliAction(_ verb: String) async {
        busy = true
        defer { busy = false }
        let arguments = ["cli", verb]
        var result = await BundledOt.run(arguments)
        if result.status == BundledOt.needsAdmin {
            // The default directory is never user input: `ot cli status` reported it.
            if let failure = BundledOt.runAsAdministrator(arguments) {
                cliError = failure.isEmpty ? nil : failure
                await refresh()
                return
            }
            result = OtOutput(status: 0, stdout: Data(), stderr: "")
        }
        cliError = result.status == 0 ? nil : result.failure
        await refresh()
    }

    func connect(_ client: McpClientStatus) async { await mcpAction("install", client) }
    func disconnect(_ client: McpClientStatus) async { await mcpAction("uninstall", client) }

    private func mcpAction(_ verb: String, _ client: McpClientStatus) async {
        busy = true
        defer { busy = false }
        let result = await BundledOt.run(["mcp", verb, "--client", client.client])
        mcpError = result.status == 0 ? nil : result.failure
        await refresh()
    }
}

// MARK: - The Settings rows

/// Command-line tools, then Claude Code and Codex: General's last two sections. Packaged builds
/// only: outside a bundle there is no `ot` to link and no stable `ot-mcp` to register.
struct CommandLineToolsSettingsSection: View {
    @ObservedObject private var tools = CommandLineToolsModel.shared

    var body: some View {
        if DaemonService.isPackaged {
            Group {
                cliSection
                mcpSection
            }
            .task { await tools.refreshIfStale() }
        }
    }

    // MARK: Command-line tools

    @ViewBuilder private var cliSection: some View {
        SettingsFormSection("Command-line tools") {
            if let cli = tools.cli {
                Text("Link ot and ot-mcp into a folder on your PATH so Terminal and your agents can run them.")
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                ForEach(cli.links, id: \.name) { link in
                    LabeledContent(link.name) {
                        Text(Self.linkLabel(link))
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .textSelection(.enabled).multilineTextAlignment(.trailing)
                    }
                }
                ForEach(Self.warnings(cli), id: \.self) { warning in
                    Text(warning).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                OTHStack(spacing: .sm) {
                    Button("Install") { Task { await tools.installCli() } }
                        .disabled(tools.busy || cli.allLinked)
                        .help("Link into \(cli.defaultDir)")
                    Button("Uninstall") { Task { await tools.uninstallCli() } }
                        .disabled(tools.busy || !cli.anyInstalled)
                    if tools.busy { ProgressView().controlSize(.small) }
                }
            } else if tools.cliError == nil {
                Text("Checking…").foregroundStyle(Tokens.Colors.textMuted)
            }
            if let error = tools.cliError {
                Text(error).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
                    .textSelection(.enabled)
            }
        }
    }

    private static func linkLabel(_ link: CliLinkStatus) -> String {
        switch link.state {
        case "linked": "Installed in \(link.dir)"
        case "missing": "Not installed"
        case "stale": "Points at another copy of the app"
        case "foreign": "Not ours: \(link.path) links elsewhere"
        case "file": "Not ours: \(link.path) is a file"
        default: "Not installed (\(link.path) is in the way)"
        }
    }

    private static func warnings(_ cli: CliStatus) -> [String] {
        var lines = cli.shadows.map(\.message)
        for link in cli.links where link.state == "linked" {
            if let other = link.shadowedBy {
                lines.append("\(link.name) is shadowed by \(other), which comes earlier on PATH.")
            }
        }
        if let dir = cli.links.first(where: { $0.state == "linked" && !$0.dirOnPath })?.dir {
            lines.append("\(dir) is not on PATH.")
        }
        return lines
    }

    // MARK: Claude Code and Codex

    @ViewBuilder private var mcpSection: some View {
        SettingsFormSection("Claude Code and Codex") {
            if let mcp = tools.mcp {
                let clients = mcp.clients.filter { $0.state != "client_missing" }
                if clients.isEmpty {
                    Text("Neither Claude Code nor Codex was found on the daemon's PATH.")
                        .foregroundStyle(Tokens.Colors.textMuted)
                } else {
                    Text("Connecting registers the OpenThrottle MCP server, so the agent can read and update your plans.")
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                ForEach(clients) { client in
                    McpClientRow(client: client, busy: tools.busy, model: tools)
                }
            } else if tools.mcpError == nil {
                Text("Checking…").foregroundStyle(Tokens.Colors.textMuted)
            }
            if let error = tools.mcpError {
                Text(error).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
                    .textSelection(.enabled)
            }
        }
    }
}

private struct McpClientRow: View {
    let client: McpClientStatus
    let busy: Bool
    let model: CommandLineToolsModel

    private var connected: Bool { client.state == "connected" }

    var body: some View {
        LabeledContent(client.label) {
            OTHStack(spacing: .sm) {
                Text(status).foregroundStyle(Tokens.Colors.textMuted)
                if connected {
                    Button("Disconnect") { Task { await model.disconnect(client) } }
                        .disabled(busy)
                } else if client.state != "customised" {
                    Button(client.state == "stale" ? "Reconnect" : "Connect") {
                        Task { await model.connect(client) }
                    }
                    .disabled(busy)
                }
            }
        }
    }

    private var status: String {
        switch client.state {
        case "connected": "Connected"
        case "stale": "Points at a moved copy of the app"
        case "customised": "Set up by hand; left alone"
        default: "Not connected"
        }
    }
}

// MARK: - Repair at launch and the first-launch sheet (D11, D12)

/// What happens at every packaged launch: `ot mcp repair` first (silent when nothing changes; a
/// failure only logs, and `ot doctor` reports the stale registration), then, once ever, the
/// "Connect Claude Code" sheet.
@MainActor
final class McpFirstLaunch: ObservableObject {
    /// Set once the sheet has been offered, whatever the user chose; it is never shown again.
    static let shownKey = "mcpConnectSheetShown"

    @Published var presenting = false
    @Published private(set) var codexInstalled = false
    @Published var alsoCodex = false
    @Published private(set) var busy = false
    @Published private(set) var error: String?
    private var started = false

    /// Whether the sheet is due, given what `ot mcp status` said. `nil` when it could not be read:
    /// then it is neither shown nor marked, so the next launch looks again.
    static func sheetDue(_ status: McpStatus?, alreadyShown: Bool) -> Bool? {
        guard let status else { return nil }
        if alreadyShown { return false }
        guard let claude = status.clients.first(where: { $0.client == "claude" }) else { return false }
        // A customised entry is the user's own setup: Settings leaves it alone, and so does the sheet.
        return claude.state == "not_connected" || claude.state == "stale"
    }

    /// Runs once per launch: repair, then the status check that decides the sheet.
    func start() async {
        guard DaemonService.isPackaged, BundledOt.exists, !started else { return }
        started = true
        let repair = await BundledOt.run(["mcp", "repair"])
        if repair.status != 0 { NSLog("ot mcp repair failed: \(repair.failure)") }
        let defaults = UserDefaults.standard
        let shown = defaults.bool(forKey: Self.shownKey)
        if shown { return }
        let output = await BundledOt.run(["mcp", "status", "--json"])
        let status = output.status == 0
            ? try? JSONDecoder().decode(McpStatus.self, from: output.stdout) : nil
        guard let due = Self.sheetDue(status, alreadyShown: shown) else { return }
        // Connected or not installed: nothing to offer, and the sheet is not to come back later.
        if !due {
            defaults.set(true, forKey: Self.shownKey)
            return
        }
        codexInstalled = status?.clients.contains { $0.client == "codex" && $0.state != "client_missing" } ?? false
        presenting = true
    }

    func dismiss() {
        UserDefaults.standard.set(true, forKey: Self.shownKey)
        presenting = false
    }

    func connect() async {
        busy = true
        error = nil
        defer { busy = false }
        var failures: [String] = []
        for client in ["claude"] + (alsoCodex && codexInstalled ? ["codex"] : []) {
            let result = await BundledOt.run(["mcp", "install", "--client", client])
            if result.status != 0 { failures.append(result.failure) }
        }
        if failures.isEmpty {
            dismiss()
        } else {
            // Shown once already: a failure here is final too, with a way to close.
            UserDefaults.standard.set(true, forKey: Self.shownKey)
            error = failures.joined(separator: "\n")
        }
    }
}

struct ConnectClaudeCodeSheet: View {
    @ObservedObject var model: McpFirstLaunch

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Text("Connect Claude Code to OpenThrottle").otFont(.title)
            Text("This lets Claude Code read and update your plans through the OpenThrottle MCP server.")
                .foregroundStyle(Tokens.Colors.textMuted)
            if model.codexInstalled {
                Toggle("Also connect Codex", isOn: $model.alsoCodex).disabled(model.busy)
            }
            if let error = model.error {
                Text(error).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
                    .textSelection(.enabled)
            }
            OTHStack(spacing: .sm) {
                Spacer()
                if model.error == nil {
                    Button("Not now") { model.dismiss() }
                        .keyboardShortcut(.cancelAction).disabled(model.busy)
                    Button("Connect") { Task { await model.connect() } }
                        .keyboardShortcut(.defaultAction).buttonStyle(.borderedProminent)
                        .disabled(model.busy)
                } else {
                    Button("Close") { model.dismiss() }
                        .keyboardShortcut(.defaultAction)
                }
            }
        }
        .otPadding(.lg)
        .frame(width: 440)
    }
}

// MARK: - The first-launch offer to link `ot` and `ot-mcp`

/// Once ever, at the first launch of a packaged app whose `ot` and `ot-mcp` are not linked: offer
/// the Settings "Install" through a sheet. A DMG install links nothing, so `ot path show` and the
/// docs' other commands would not run. It waits for the daemon (whose login-shell PATH decides the
/// folder, and which reports a shell alias that would hide `ot`) and for the Claude Code sheet.
@MainActor
final class CliFirstLaunch: ObservableObject {
    /// Set once the sheet has been offered, or found unnecessary; it is never shown again.
    static let shownKey = "cliLinkSheetShown"

    @Published var presenting = false
    @Published private(set) var status: CliStatus?
    @Published private(set) var busy = false
    @Published private(set) var error: String?
    private let tools = CommandLineToolsModel()
    private var started = false

    /// Whether the sheet is due, given what `ot cli status` said. `nil` when it could not be read:
    /// then it is neither shown nor marked, so the next launch looks again.
    static func sheetDue(_ status: CliStatus?, alreadyShown: Bool) -> Bool? {
        guard let status else { return nil }
        if alreadyShown { return false }
        return status.inBundle && !status.allLinked && !status.blocked
    }

    func start(after mcp: McpFirstLaunch) async {
        guard DaemonService.isPackaged, BundledOt.exists, !started else { return }
        started = true
        let defaults = UserDefaults.standard
        let shown = defaults.bool(forKey: Self.shownKey)
        if shown { return }
        let output = await BundledOt.run(["cli", "status", "--json"])
        let status = output.status == 0
            ? try? JSONDecoder().decode(CliStatus.self, from: output.stdout) : nil
        guard let due = Self.sheetDue(status, alreadyShown: shown) else { return }
        if !due {
            defaults.set(true, forKey: Self.shownKey)
            return
        }
        // One sheet at a time: the Claude Code one goes first.
        while mcp.presenting { try? await Task.sleep(nanoseconds: 300_000_000) }
        self.status = status
        presenting = true
    }

    func dismiss() {
        UserDefaults.standard.set(true, forKey: Self.shownKey)
        presenting = false
    }

    func install() async {
        busy = true
        error = nil
        defer { busy = false }
        await tools.installCli()
        if let failure = tools.cliError {
            // Shown once already: a failure here is final too, with a way to close.
            UserDefaults.standard.set(true, forKey: Self.shownKey)
            error = failure
        } else {
            dismiss()
        }
    }
}

struct LinkCommandLineToolsSheet: View {
    @ObservedObject var model: CliFirstLaunch

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Text("Put ot on your PATH").otFont(.title)
            Text("Link ot and ot-mcp into \(model.status?.defaultDir ?? "a folder on your PATH") so Terminal and your agents can run them. You can undo this in Settings.")
                .foregroundStyle(Tokens.Colors.textMuted)
            ForEach(model.status?.shadows ?? [], id: \.name) { shadow in
                Text(shadow.message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if let error = model.error {
                Text(error).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
                    .textSelection(.enabled)
            }
            OTHStack(spacing: .sm) {
                Spacer()
                if model.error == nil {
                    Button("Not now") { model.dismiss() }
                        .keyboardShortcut(.cancelAction).disabled(model.busy)
                    Button("Install") { Task { await model.install() } }
                        .keyboardShortcut(.defaultAction).buttonStyle(.borderedProminent)
                        .disabled(model.busy)
                } else {
                    Button("Close") { model.dismiss() }
                        .keyboardShortcut(.defaultAction)
                }
            }
        }
        .otPadding(.lg)
        .frame(width: 440)
    }
}

// MARK: - The menu bar's "Claude Code not found" (D6)

/// What `ot doctor --json` says about Claude Code, for the menu bar. The daemon's `agents.list` is
/// what decides it; a fallback PATH alone never does.
@MainActor
final class ClaudeCodeWatch: ObservableObject {
    enum State: Equatable {
        case unknown
        case found
        /// `source` is `system.info`'s PATH source (`login_shell`, `last_good`, `static`, `inherited`).
        case missing(source: String?)
    }

    @Published private(set) var state: State = .unknown
    private var refreshing = false

    private struct Report: Decodable {
        struct Agent: Decodable { let id: String; let installed: Bool }
        struct Daemon: Decodable {
            struct Path: Decodable { let source: String }
            let path: Path
        }
        let agents: [Agent]
        let daemon: Daemon?
    }

    func refresh() async {
        guard BundledOt.exists, !refreshing else { return }
        refreshing = true
        defer { refreshing = false }
        // Exit status 1 only means a problem was found; the JSON is still on stdout.
        let output = await BundledOt.run(["doctor", "--json"])
        guard let report = try? JSONDecoder().decode(Report.self, from: output.stdout),
            let claude = report.agents.first(where: { $0.id == "claude" })
        else {
            state = .unknown
            return
        }
        state = claude.installed ? .found : .missing(source: report.daemon?.path.source)
    }

    /// The click on "Claude Code not found": the PATH source, then the fix.
    func explain(restart: @escaping () -> Void) {
        guard case let .missing(source) = state else { return }
        let alert = NSAlert()
        alert.messageText = "Claude Code not found"
        alert.informativeText = Self.explanation(source: source)
        alert.addButton(withTitle: "Restart Daemon")
        alert.addButton(withTitle: "Close")
        NSApplication.shared.activate(ignoringOtherApps: true)
        if alert.runModal() == .alertFirstButtonReturn { restart() }
    }

    static func explanation(source: String?) -> String {
        let origin = switch source {
        case "login_shell": "The daemon took its PATH from your login shell, and claude is not on it."
        case "last_good":
            "Your login shell could not be asked this time, so the daemon used the last PATH it reported, and claude is not on it."
        case "static":
            "Your login shell could not be asked, so the daemon used a built-in PATH, which does not include claude."
        case "inherited": "The daemon kept the PATH it was started with, and claude is not on it."
        default: "The daemon could not find claude on its PATH."
        }
        return origin + "\n\nIf claude is installed, add its folder with:\n\not path add <dir>\n\n"
            + "then choose Restart Daemon. Install the command-line tools in Settings to get ot in Terminal."
    }
}
#endif
