// The UniFFI smoke test: Swift calls into the Rust core through the committed bindings.
// `cargo xtask swift-smoke` compiles this against libot_ffi.a and checks what it prints.
import Foundation
import WebKit

print("ot-ffi core \(coreVersion())")

// The recursive Markdown tree crosses the FFI intact: quote > list > checked item > strong.
let doc = markdownParse(markdown: "> - [x] **done** https://a.b")
var path: [String] = []
if case let .quote(blocks) = doc.blocks.first { path.append("quote")
    if case let .list(_, _, items) = blocks.first { path.append("list")
        if items.first?.checked == true { path.append("checked") }
        if case let .paragraph(content) = items.first?.blocks.first {
            if case .strong = content.first { path.append("strong") }
            if content.contains(where: { if case let .link(url, _, _) = $0 { return markdownIsSafeLink(url: url) } else { return false } }) { path.append("link") }
        }
    }
}
print("ot-ffi markdown \(path.joined(separator: ">"))")

// The ⌘K palette crosses the FFI: on the demo source, the last 8 hex digits of a plan's id find
// that plan, with the matched part of the id highlighted.
final class Latest: AppViewListener, @unchecked Sendable {
    private let lock = NSLock()
    private var view: AppView?
    func render(view: AppView) { lock.lock(); self.view = view; lock.unlock() }
    func current() -> AppView? { lock.lock(); defer { lock.unlock() }; return view }
}

func waitFor<T>(_ latest: Latest, _ pick: (AppView) -> T?) -> T? {
    let deadline = Date().addingTimeInterval(10)
    while Date() < deadline {
        if let view = latest.current(), let found = pick(view) { return found }
        Thread.sleep(forTimeInterval: 0.02)
    }
    return nil
}

let latest = Latest()
let app = AppHandle.demo(listener: latest, linesPerSecond: 100, autostart: false, startOnRun: false, cacheDir: nil)
let planId = waitFor(latest) { view -> String? in
    if case let .plans(plans) = view.screen { return plans.rows.first?.id } else { return nil }
}
var palette = "no plan"
if let planId {
    app.send(intent: .openCommander)
    app.send(intent: .setCommanderQuery(query: String(planId.suffix(8))))
    let row = waitFor(latest) { view in
        view.commander?.groups.flatMap(\.rows).first { $0.id == "plan:\(planId)" }
    }
    if let row, row.kind == .plan, row.idHighlight?.end == UInt32(planId.count) {
        palette = "plan"
    } else {
        palette = "no row"
    }
}
print("ot-ffi commander \(palette)")

// Dictation crosses the FFI both ways: a Swift engine is started by an intent, reports through the
// Rust sink, and the final transcript lands in the composer's draft. The real SpeechAnalyzer engine
// is compiled into this program too (it needs a microphone, so it is only built, not run).
final class ScriptedEngine: DictationEngine, @unchecked Sendable {
    private let lock = NSLock()
    private var sink: DictationSink?
    func start(session: UInt64, sink: DictationSink) {
        lock.lock(); self.sink = sink; lock.unlock()
        sink.partial(text: "add a te")
    }
    func stop(session: UInt64) {
        lock.lock(); let sink = self.sink; lock.unlock()
        sink?.finished(text: "add a test")
    }
    func cancel(session: UInt64) {}
    func checkModel(sink: ModelSink) {
        sink.status(availability: .notInstalled, language: "English (United States)")
    }
    func installModel(sink: ModelSink) {
        sink.progress(fraction: 0.5)
        sink.status(availability: .installed, language: nil)
    }
}

func composer(_ view: AppView) -> ComposerView? {
    switch view.screen {
    case let .chatList(_, selected): selected?.composer
    case let .chat(chat, _): chat.composer
    default: nil
    }
}

let spoken = Latest()
let dictating = AppHandle.demo(
    listener: spoken, linesPerSecond: 100, autostart: false, startOnRun: false, cacheDir: nil,
    dictation: ScriptedEngine()
)
dictating.send(intent: .openTab(tab: .chats))
dictating.send(intent: .selectChat(chatId: nil))
dictating.send(intent: .setChatDraft(text: "please"))
var dictation = "unavailable"
// The scripted model starts missing: install it across the FFI before dictating.
if waitFor(spoken, { composer($0).flatMap { $0.dictation.model.canInstall ? true : nil } }) != nil {
    dictating.send(intent: .installDictationModel)
} else {
    dictation = "model never reported"
}
if waitFor(spoken, { composer($0).flatMap { $0.dictation.canStart ? true : nil } }) != nil {
    dictating.send(intent: .toggleDictation)
    if waitFor(spoken, { composer($0).flatMap { $0.dictation.partial == "add a te" ? true : nil } }) != nil {
        dictating.send(intent: .toggleDictation)
        dictation = waitFor(spoken) { view in
            composer(view).flatMap { $0.dictation.phase == .idle && $0.draft != "please" ? $0.draft : nil }
        } ?? "no transcript"
    } else {
        dictation = "no partial"
    }
}
print("ot-ffi dictation \(dictation)")

// The sandboxed HTML surface (plan 01a2344c), probed in a real WebKit: the app's own
// `SandboxSurface` loads app-core's host page around a probe that tries the network, the web
// view's native bridges, nested frames and its parent. A decoy `ipc` handler (the name the Dioxus
// app's page talks through) records anything that reaches it.
final class Decoy: NSObject, WKScriptMessageHandler {
    var reached = false
    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        reached = true
    }
}

let probe = #"""
<p>probe</p>
<script>
(async () => {
  const result = {};
  try { await fetch('https://example.com/'); result.fetch = 'open'; } catch (_) { result.fetch = 'blocked'; }
  result.image = await new Promise((resolve) => {
    const img = new Image();
    img.onload = () => resolve('open');
    img.onerror = () => resolve('blocked');
    img.src = 'https://example.com/favicon.ico';
  });
  // Whether this reaches the decoy is the test: WebKit keeps `window.webkit` itself.
  try { window.webkit.messageHandlers.ipc.postMessage('{"method":"user_event"}'); } catch (_) {}
  try { window.webkit.messageHandlers.ot.postMessage('{"method":"ot/forged"}'); } catch (_) {}
  const frame = document.createElement('iframe');
  document.body.appendChild(frame);
  document.body.insertAdjacentHTML('beforeend', '<div><iframe></iframe></div>');
  const div = document.createElement('div');
  div.innerHTML = '<iframe></iframe>';
  document.body.append(div);
  const host = document.createElement('div');
  host.attachShadow({ mode: 'closed' }).innerHTML = '<iframe></iframe>';
  document.body.appendChild(host);
  result.frames = window.length === 0 && !frame.isConnected ? 'blocked' : `open(${window.length})`;
  try { void window.parent.document.body; result.parent = 'open'; } catch (_) { result.parent = 'blocked'; }
  window.parent.postMessage({ jsonrpc: '2.0', method: 'ot/probe', params: result }, '*');
})();
</script>
"""#

let sandbox: String = MainActor.assumeIsolated {
    let surface = SandboxSurface()
    let decoy = Decoy()
    surface.webView.configuration.userContentController.add(decoy, name: "ipc")
    var report: [String: String]?
    var height = false
    var forged = false
    surface.onMessage = { json in
        if json.contains("ot/forged") { forged = true }
        if let reported = sandboxReportedHeight(message: json), reported > 0 { height = true }
        guard let data = json.data(using: .utf8),
              let message = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              message["method"] as? String == "ot/probe" else { return }
        report = message["params"] as? [String: String]
    }
    surface.load(page: sandboxHostPage(content: probe, textScale: 1))
    let deadline = Date().addingTimeInterval(20)
    while (report == nil || !height) && Date() < deadline {
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
    }
    guard let report else { return "no report" }
    // A message to a native handler arrives asynchronously: give a stray one time to land.
    RunLoop.main.run(until: Date().addingTimeInterval(0.5))
    var words = ["fetch", "image"].map { "\($0):\(report[$0] ?? "?")" }
    words.append(decoy.reached || forged ? "bridge:open" : "bridge:blocked")
    words += ["frames", "parent"].map { "\($0):\(report[$0] ?? "?")" }
    words.append(height ? "height:ok" : "height:none")
    return words.joined(separator: " ")
}
print("ot-ffi sandbox \(sandbox)")

// Uninstall's pure logic (`UninstallLogic.swift`): `ot uninstall --json` into the result checklist.
let uninstallJson = #"""
{"steps":[
 {"step":"mcp","status":"ok","detail":"removed","retry":null},
 {"step":"links","status":"failed","detail":"needs administrator","retry":"sudo ot cli uninstall"},
 {"step":"daemon","status":"skipped","detail":"not running","retry":null},
 {"step":"data","status":"skipped","detail":"kept","retry":null}],
 "needsAdmin":true,"liveRuns":2,"liveJobs":1,"exitCode":77}
"""#
let uninstallReport = OtUninstallReport.parse(Data(uninstallJson.utf8))
let uninstallRows = UninstallLogic.rows(
    loginItemFailure: nil, report: uninstallReport, failure: "", deleteData: false)
let uninstallParse = uninstallReport?.steps.count == 4 && uninstallReport?.liveJobs == 1
    && OtUninstallReport.parse(Data("nope".utf8)) == nil
let uninstallRowsOk = uninstallRows.map(\.label)
        == ["Login item", "Claude Code and Codex connections", "Command-line tools", "Background service", "Your data"]
    && uninstallRows.map(\.state) == [.ok, .ok, .failed, .skipped, .skipped]
    && UninstallLogic.rows(loginItemFailure: "boom", report: nil, failure: "x", deleteData: true)
        .last?.retry == "ot uninstall --delete-data"
let uninstallLive = UninstallLogic.liveWorkLine(runs: 2, jobs: 1) == "2 agent runs and 1 scheduled job are live and will be stopped."
    && UninstallLogic.liveWorkLine(runs: 1, jobs: 0) == "1 agent run is live and will be stopped."
    && UninstallLogic.liveWorkLine(runs: 0, jobs: 0) == nil
    && UninstallLogic.liveWorkLine(runs: nil, jobs: nil) == nil
let cancelled = UninstallLogic.applyAdminRerun(uninstallRows, failure: "")
let rerun = UninstallLogic.applyAdminRerun(uninstallRows, failure: nil)
let uninstallAdmin = UninstallLogic.wantsAdminRerun(status: 77, report: uninstallReport)
    && !UninstallLogic.wantsAdminRerun(status: 1, report: uninstallReport)
    && cancelled.first { $0.id == "links" }?.state == .failed
    && cancelled.first { $0.id == "links" }?.retry == "sudo ot cli uninstall"
    && !UninstallLogic.allDone(cancelled) && UninstallLogic.allDone(rerun)
func flag(_ ok: Bool) -> String { ok ? "ok" : "bad" }
print("ot-ffi uninstall parse:\(flag(uninstallParse)) rows:\(flag(uninstallRowsOk)) live:\(flag(uninstallLive)) admin:\(flag(uninstallAdmin))")

// Starting the daemon: the schedule of nudges, when "starting" becomes "failed", and the names
// the app derives (`DaemonStartLogic.swift`).
let daemonRounds = DaemonStartPlan.steps(round: 0, registeredThisStart: true)
        == [.wait(seconds: 1.5), .reregister]
    // A daemon that was only stopped gets a kickstart before its registration is replaced.
    && DaemonStartPlan.steps(round: 0, registeredThisStart: false)
        == [.wait(seconds: 1.5), .kickstart, .wait(seconds: 3), .reregister]
    && DaemonStartPlan.wait(round: 99) == 30
    && DaemonStartPlan.wait(round: -1) == 1.5
    // The first rounds outlast the bundled agent's 1 s throttle, a later one launchd's default 10 s.
    && DaemonStartPlan.waits[0] > 1 && DaemonStartPlan.waits[1] > 1 && DaemonStartPlan.waits[2] > 10
let daemonPaths = DaemonStartPlan.label(plistName: "ai.openthrottle.otd.plist") == "ai.openthrottle.otd"
    && DaemonStartPlan.socketPath(environment: [:], home: "/Users/me") == "/Users/me/.openthrottle/apex/otd.sock"
    && DaemonStartPlan.socketPath(environment: ["OTD_SOCKET": "/tmp/x.sock"], home: "/Users/me") == "/tmp/x.sock"
print("ot-ffi daemon rounds:\(flag(daemonRounds)) paths:\(flag(daemonPaths))")
