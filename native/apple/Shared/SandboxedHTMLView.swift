// A sandboxed HTML surface in the chat transcript (plan 01a2344c): an agent's visual or an MCP App,
// in its own `SandboxSurface`, themed by the design tokens at the user's text size and as tall as
// its content. The Dioxus app draws the same document in a frame (`crates/ui/src/sandbox.rs`).

import SwiftUI
import WebKit

struct SandboxedHTMLView: View {
    /// The untrusted HTML: app-core wraps it (`sandboxHostPage`).
    let content: String
    /// What the surface is, for VoiceOver ("Visual: Build times").
    let label: String
    /// Every message the content sends, as JSON text. Size reports are handled here first.
    var onMessage: ((String) -> Void)?
    /// Messages for the content, oldest first. Each is posted once, in order, as it appears.
    var outbox: [String] = []

    @Environment(\.otTextScale) private var textScale
    @State private var height: CGFloat = 0

    var body: some View {
        SandboxWebView(
            page: sandboxHostPage(content: content, textScale: Float(textScale)),
            outbox: outbox,
            onMessage: { json in
                if let reported = sandboxReportedHeight(message: json) {
                    height = CGFloat(reported)
                }
                onMessage?(json)
            }
        )
        .frame(height: max(height, 1))
        .frame(maxWidth: .infinity)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(label)
    }
}

#if os(macOS)
private typealias Representable = NSViewRepresentable
#else
private typealias Representable = UIViewRepresentable
#endif

private struct SandboxWebView: Representable {
    let page: String
    let outbox: [String]
    let onMessage: (String) -> Void

    @MainActor
    final class Coordinator {
        let surface = SandboxSurface()
        var delivered = 0
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    #if os(macOS)
    func makeNSView(context: Context) -> WKWebView { make(context) }
    func updateNSView(_ view: WKWebView, context: Context) { update(context) }
    #else
    func makeUIView(context: Context) -> WKWebView { make(context) }
    func updateUIView(_ view: WKWebView, context: Context) { update(context) }
    #endif

    private func make(_ context: Context) -> WKWebView {
        update(context)
        return context.coordinator.surface.webView
    }

    private func update(_ context: Context) {
        let coordinator = context.coordinator
        coordinator.surface.onMessage = onMessage
        coordinator.surface.load(page: page)
        // A shorter outbox is a new conversation with the content (it reloaded): start again.
        if outbox.count < coordinator.delivered { coordinator.delivered = 0 }
        for json in outbox.dropFirst(coordinator.delivered) {
            coordinator.surface.deliver(json)
        }
        coordinator.delivered = outbox.count
    }
}
