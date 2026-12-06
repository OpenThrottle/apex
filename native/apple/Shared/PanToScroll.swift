// Press and drag the main route body to scroll it, like the Dioxus `PAN_SCRIPT` (P11).
// macOS only; on iOS both modifiers are no-ops (touch already pans a ScrollView).

import SwiftUI
#if os(macOS)
import AppKit
#endif

extension View {
    /// Apply inside a `ScrollView`'s content (on the container `VStack`) to let a left-mouse press
    /// on empty or plain-text space pan the scroll view vertically.
    ///
    /// Eligibility (decided on the mouse-down, because once an event is delivered to a control or a
    /// drag source it cannot be taken back):
    /// 1. The press is inside this scroll view's visible area and not on its scroller.
    /// 2. The AppKit hit view (and its ancestors up to our scroll view) is not an `NSControl`,
    ///    `NSText`, a view that registers drag types, or a nested `NSScrollView`.
    /// 3. The accessibility element under the point, and its parents up to the scroll area, is not
    ///    interactive (button, menu, popup, text field, checkbox, link, slider, ...). SwiftUI draws
    ///    most controls without a distinct `NSView`, so this role check is the only generic signal.
    /// 4. The point is not inside a view marked with ``panExcluded()``: `.draggable` rows and cards
    ///    (SwiftUI exposes no way to ask a view whether it is a drag source) and
    ///    `.textSelection(.enabled)` text.
    ///
    /// A pan starts only after 5pt of movement, so clicks and drags that never reach the threshold
    /// pass through unchanged. After it starts, the drag and the matching mouse-up are consumed
    /// (the click that ends a pan is swallowed) and the cursor is a closed hand.
    ///
    /// Risks: (a) the heuristic in 3 relies on the accessibility tree, so a custom tappable view
    /// with no accessibility role (a bare `onTapGesture`) is treated as pannable; a press on it
    /// that moves 5pt pans instead of being a (failed) tap, which is the desired outcome for taps
    /// but means a bare drag gesture there never fires. (b) A new `.draggable` or selectable text
    /// inside a pan zone must adopt ``panExcluded()``. (c) The mouse-down is delivered to SwiftUI
    /// before the pan starts and the mouse-up is swallowed after it, so a view tracking a press
    /// sees no end event; the next press resets it. (d) If SwiftUI ever stops backing `ScrollView`
    /// with an `NSScrollView`, the anchor finds none and panning silently does nothing.
    func panToScroll() -> some View {
        #if os(macOS)
        background(PanAnchor().frame(width: 0, height: 0))
        #else
        self
        #endif
    }

    /// Mark this view as one a press must never turn into a pan: a `.draggable` source, or text
    /// the user can select. Placed as a background, so it takes no space and no hits.
    func panExcluded() -> some View {
        #if os(macOS)
        background(PanExclusionMarker())
        #else
        self
        #endif
    }
}

#if os(macOS)

/// Zero-size view whose frame is a no-pan region; found by the monitor through `PanExclusions`.
private struct PanExclusionMarker: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView { PanExclusionView() }
    func updateNSView(_ view: NSView, context: Context) {}
}

private final class PanExclusionView: NSView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window != nil { PanExclusions.shared.add(self) } else { PanExclusions.shared.remove(self) }
    }
    deinit { PanExclusions.shared.remove(self) }
}

/// Only touched on the main thread (view lifecycle and the event monitor).
private final class PanExclusions: @unchecked Sendable {
    static let shared = PanExclusions()
    private var views = NSHashTable<NSView>.weakObjects()
    func add(_ view: NSView) { views.add(view) }
    func remove(_ view: NSView) { views.remove(view) }
    func contains(windowPoint: NSPoint, in window: NSWindow) -> Bool {
        views.allObjects.contains { view in
            guard view.window === window else { return false }
            return view.convert(view.bounds, to: nil).contains(windowPoint)
        }
    }
}

private struct PanAnchor: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView { PanAnchorView() }
    func updateNSView(_ view: NSView, context: Context) {}
}

private final class PanAnchorView: NSView {
    private static let threshold: CGFloat = 5
    private static let interactiveRoles: Set<NSAccessibility.Role> = [
        .button, .popUpButton, .menuButton, .menu, .menuItem, .textField, .textArea,
        .checkBox, .radioButton, .radioGroup, .slider, .link, .comboBox, .incrementor,
        .disclosureTriangle, .colorWell, .scrollBar,
    ]

    private var monitor: Any?
    private var pressWindowPoint: NSPoint?
    private var startOrigin = NSPoint.zero
    private var startPoint = NSPoint.zero
    private var panning = false
    private weak var pannedScrollView: NSScrollView?

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window != nil { install() } else { uninstall() }
    }

    deinit {
        if let monitor { NSEvent.removeMonitor(monitor) }
    }

    private func install() {
        guard monitor == nil else { return }
        monitor = NSEvent.addLocalMonitorForEvents(
            matching: [.leftMouseDown, .leftMouseDragged, .leftMouseUp]
        ) { [weak self] event in
            MainActor.assumeIsolated { self?.handle(event) ?? event }
        }
    }

    private func uninstall() {
        if let monitor { NSEvent.removeMonitor(monitor) }
        monitor = nil
        endPan()
        pressWindowPoint = nil
    }

    private func handle(_ event: NSEvent) -> NSEvent? {
        switch event.type {
        case .leftMouseDown:
            pressWindowPoint = nil
            panning = false
            if eligible(event) { pressWindowPoint = event.locationInWindow }
            return event
        case .leftMouseDragged:
            guard let press = pressWindowPoint, let scrollView = enclosingScrollView else { return event }
            let point = event.locationInWindow
            if !panning {
                guard hypot(point.x - press.x, point.y - press.y) >= Self.threshold else { return event }
                panning = true
                pannedScrollView = scrollView
                startPoint = point
                startOrigin = scrollView.contentView.bounds.origin
                NSCursor.closedHand.push()
            }
            pan(scrollView, to: point)
            return nil
        case .leftMouseUp:
            let wasPanning = panning
            endPan()
            pressWindowPoint = nil
            return wasPanning ? nil : event
        default:
            return event
        }
    }

    private func pan(_ scrollView: NSScrollView, to point: NSPoint) {
        guard let document = scrollView.documentView else { return }
        let dy = point.y - startPoint.y
        // Window y points up. In a flipped document, content follows the pointer when the clip
        // origin moves the same way; in an unflipped one, the opposite way.
        var origin = startOrigin
        origin.y += document.isFlipped ? dy : -dy
        let clip = scrollView.contentView
        origin = clip.constrainBoundsRect(NSRect(origin: origin, size: clip.bounds.size)).origin
        origin.x = clip.bounds.origin.x
        clip.scroll(to: origin)
        scrollView.reflectScrolledClipView(clip)
    }

    private func endPan() {
        if panning { NSCursor.pop() }
        panning = false
        pannedScrollView = nil
    }

    // MARK: Eligibility

    private func eligible(_ event: NSEvent) -> Bool {
        guard let window, event.window === window, let scrollView = enclosingScrollView,
              let content = window.contentView
        else { return false }
        let windowPoint = event.locationInWindow
        let local = scrollView.convert(windowPoint, from: nil)
        guard scrollView.bounds.contains(local), scrollView.window === window else { return false }

        // The topmost view must be inside our scroll view (not an overlay) and not interactive.
        guard let hit = content.hitTest(content.convert(windowPoint, from: nil)),
              hit === scrollView || hit.isDescendant(of: scrollView)
        else { return false }
        var view: NSView? = hit
        while let current = view, current !== scrollView {
            if current is NSControl || current is NSText || current is NSScroller
                || current is NSScrollView || !current.registeredDraggedTypes.isEmpty { return false }
            view = current.superview
        }

        if PanExclusions.shared.contains(windowPoint: windowPoint, in: window) { return false }
        return !hitsInteractiveElement(windowPoint: windowPoint, window: window, scrollView: scrollView)
    }

    /// SwiftUI's accessibility nodes answer `accessibilityRole` without bridging to
    /// `NSAccessibilityProtocol`, so ask through the selector when the cast fails.
    private static func role(of element: Any) -> NSAccessibility.Role? {
        if let element = element as? NSAccessibilityProtocol { return element.accessibilityRole() }
        let selector = NSSelectorFromString("accessibilityRole")
        guard let object = element as? NSObject, object.responds(to: selector),
              let raw = object.perform(selector)?.takeUnretainedValue() as? String
        else { return nil }
        return NSAccessibility.Role(rawValue: raw)
    }

    private func hitsInteractiveElement(windowPoint: NSPoint, window: NSWindow, scrollView: NSScrollView) -> Bool {
        guard let content = window.contentView else { return false }
        let screenPoint = window.convertPoint(toScreen: windowPoint)
        var element: Any? = content.accessibilityHitTest(screenPoint)
        var depth = 0
        while let current = element, depth < 12 {
            if let view = current as? NSView, view === scrollView { return false }
            let role = Self.role(of: current)
            if let role {
                if Self.interactiveRoles.contains(role) { return true }
                if role == .scrollArea { return false }
            }
            let parent = current as? NSAccessibilityElementProtocol
            element = parent?.accessibilityParent()
            depth += 1
        }
        return false
    }
}

#endif
