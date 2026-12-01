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
