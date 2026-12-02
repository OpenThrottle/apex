// The sandboxed HTML surface's web view (plan 01a2344c): one WKWebView per agent visual or MCP App,
// holding app-core's host page (`sandboxHostPage`), which holds the content in a sandboxed frame.
//
// The page's own policy and sandbox keep the content off the network and away from the app. This
// file adds the native walls around them, so a hole in one layer is not a hole in all:
// - a content rule list blocks every load that is not `about:`, `data:` or `blob:`;
// - the navigation delegate refuses every navigation but the page's own load and its frame's
//   `srcdoc`, and the UI delegate refuses every new window;
// - the website data store is non-persistent, so nothing is stored or shared between surfaces;
// - the only message handler is `ot`, and only the main frame (the host page's relay) is heard.
//
// It imports no SwiftUI, so `cargo xtask swift-smoke` compiles it and probes the sandbox in a real
// WebKit (`native/smoke/main.swift`).

import Foundation
import WebKit

/// One sandboxed web view and its message channel.
@MainActor
final class SandboxSurface: NSObject {
    let webView: WKWebView
    /// Every message the content sent, as JSON text (the relay's), on the main actor.
    var onMessage: ((String) -> Void)?
    private var page: String?
    private var loaded: String?

    override init() {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        config.defaultWebpagePreferences.allowsContentJavaScript = true
        #if os(iOS)
        config.allowsInlineMediaPlayback = true
        config.dataDetectorTypes = []
        #endif
        let relay = WeakRelay()
        config.userContentController.add(relay, name: "ot")
        webView = SurfaceWebView(frame: .zero, configuration: config)
        super.init()
        relay.surface = self
        webView.navigationDelegate = self
        webView.uiDelegate = self
        #if os(macOS)
        webView.setValue(false, forKey: "drawsBackground")
        webView.allowsMagnification = false
        #else
        webView.isOpaque = false
        webView.backgroundColor = .clear
        webView.scrollView.backgroundColor = .clear
        webView.scrollView.isScrollEnabled = false
        webView.scrollView.contentInsetAdjustmentBehavior = .never
        #endif
        webView.allowsLinkPreview = false
    }

    /// Show `page` (a `sandboxHostPage`), once the blocking rules are in place. The same page again
    /// is a no-op, so a SwiftUI update does not reload the content.
    func load(page: String) {
        guard page != self.page else { return }
        self.page = page
        SandboxRules.withRules { [weak self] rules in
            guard let self, self.page == page, self.loaded != page else { return }
            guard let rules else {
                // Without the rules there is one wall fewer: show nothing rather than less safely.
                self.loaded = page
                return
            }
            let controller = self.webView.configuration.userContentController
            controller.removeAllContentRuleLists()
            controller.add(rules)
            self.loaded = page
            self.webView.loadHTMLString(page, baseURL: nil)
        }
    }

    /// Post `json` (one JSON-RPC message) into the content's frame.
    func deliver(_ json: String) {
        guard let literal = try? String(data: JSONEncoder().encode(json), encoding: .utf8) else { return }
        webView.evaluateJavaScript("window.otDeliver && otDeliver(\(literal))", completionHandler: nil)
    }

    fileprivate func received(_ message: WKScriptMessage) {
        // Only the host page's relay speaks for the frame; anything a nested frame sends is ignored.
        guard message.frameInfo.isMainFrame, let body = message.body as? String else { return }
        onMessage?(body)
    }
}

extension SandboxSurface: WKNavigationDelegate, WKUIDelegate {
    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
    ) {
        let url = navigationAction.request.url?.absoluteString ?? ""
        decisionHandler(url == "about:blank" || url == "about:srcdoc" ? .allow : .cancel)
    }

    func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        nil
    }
}

/// The surface's web view. It is always as tall as its content, so it never scrolls itself; on macOS
/// a web view still takes every scroll-wheel event over it, which would stop the transcript around it
/// from scrolling. Those events go on to the view behind it instead.
final class SurfaceWebView: WKWebView {
    #if os(macOS)
    override func scrollWheel(with event: NSEvent) {
        nextResponder?.scrollWheel(with: event)
    }
    #endif
}

/// The `ot` handler, holding its surface weakly (a user content controller retains its handlers).
private final class WeakRelay: NSObject, WKScriptMessageHandler {
    weak var surface: SandboxSurface?

    func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage
    ) {
        MainActor.assumeIsolated { surface?.received(message) }
    }
}

/// The content rule list every surface loads under: block everything, then let `about:`, `data:`
/// and `blob:` through. Compiled once per process.
@MainActor
enum SandboxRules {
    private static let source = """
    [
      {"trigger": {"url-filter": ".*"}, "action": {"type": "block"}},
      {"trigger": {"url-filter": "^about:"}, "action": {"type": "ignore-previous-rules"}},
      {"trigger": {"url-filter": "^data:"}, "action": {"type": "ignore-previous-rules"}},
      {"trigger": {"url-filter": "^blob:"}, "action": {"type": "ignore-previous-rules"}}
    ]
    """
    private static var compiled: WKContentRuleList?
    private static var failed = false
    private static var waiting: [(WKContentRuleList?) -> Void] = []

    static func withRules(_ use: @escaping (WKContentRuleList?) -> Void) {
        if compiled != nil || failed {
            use(compiled)
            return
        }
        waiting.append(use)
        guard waiting.count == 1 else { return }
        WKContentRuleListStore.default().compileContentRuleList(
            forIdentifier: "ot-sandbox-v2", encodedContentRuleList: source
        ) { rules, _ in
            MainActor.assumeIsolated {
                compiled = rules
                failed = rules == nil
                let callbacks = waiting
                waiting = []
                callbacks.forEach { $0(rules) }
            }
        }
    }
}
