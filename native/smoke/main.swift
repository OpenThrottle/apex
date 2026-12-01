// The UniFFI smoke test: Swift calls into the Rust core through the committed bindings.
// `cargo xtask swift-smoke` compiles this against libot_ffi.a and checks what it prints.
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
