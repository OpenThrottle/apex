// The UniFFI smoke test: Swift calls into the Rust core through the committed bindings.
// `cargo xtask swift-smoke` compiles this against libot_ffi.a and checks what it prints.
import Foundation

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
