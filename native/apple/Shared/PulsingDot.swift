// The running-status pulse, run by Core Animation in the render server.
//
// A SwiftUI `repeatForever` animation is driven from the main thread: every frame is a transaction
// that lays out the whole window, which kept the idle app at 40-58% CPU on a 120 Hz display with a
// few running plans on screen. A `CABasicAnimation` on a layer costs the app nothing per frame.

import QuartzCore
import SwiftUI

/// A filled dot whose opacity pulses while it is in a window. `StatusDot` uses it for active rows.
struct PulsingDot {
    let color: Color

    /// The pulse: full to 35% opacity and back, 0.7s each way.
    fileprivate static func pulse() -> CABasicAnimation {
        let pulse = CABasicAnimation(keyPath: "opacity")
        pulse.fromValue = 1.0
        pulse.toValue = 0.35
        pulse.duration = 0.7
        pulse.autoreverses = true
        pulse.repeatCount = .infinity
        pulse.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
        // Kept across the app going inactive or a window moving between screens.
        pulse.isRemovedOnCompletion = false
        return pulse
    }
}

private let pulseKey = "ot.pulse"

/// The dot layer and its pulse, shared by the AppKit and UIKit hosts.
private final class PulseLayer {
    let dot = CALayer()

    func layout(in bounds: CGRect) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        dot.frame = bounds
        dot.cornerRadius = min(bounds.width, bounds.height) / 2
        CATransaction.commit()
    }

    func set(color: CGColor) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        dot.backgroundColor = color
        CATransaction.commit()
    }

    /// Runs the pulse while the dot is on screen, and drops it when it leaves.
    func update(inWindow: Bool) {
        if inWindow {
            if dot.animation(forKey: pulseKey) == nil { dot.add(PulsingDot.pulse(), forKey: pulseKey) }
        } else {
            dot.removeAnimation(forKey: pulseKey)
        }
    }
}

#if os(macOS)
import AppKit

extension PulsingDot: NSViewRepresentable {
    func makeNSView(context: Context) -> PulsingDotView { PulsingDotView() }

    func updateNSView(_ view: PulsingDotView, context: Context) {
        view.pulse.set(color: color.resolve(in: context.environment).cgColor)
    }
}

final class PulsingDotView: NSView {
    fileprivate let pulse = PulseLayer()

    init() {
        super.init(frame: .zero)
        // Layer-hosting: the view owns a plain layer tree that AppKit never redraws.
        layer = CALayer()
        wantsLayer = true
        layer?.addSublayer(pulse.dot)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    override var isFlipped: Bool { true }

    override func layout() {
        super.layout()
        pulse.layout(in: bounds)
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        pulse.update(inWindow: window != nil)
    }
}
#else
import UIKit

extension PulsingDot: UIViewRepresentable {
    func makeUIView(context: Context) -> PulsingDotView { PulsingDotView() }

    func updateUIView(_ view: PulsingDotView, context: Context) {
        view.pulse.set(color: color.resolve(in: context.environment).cgColor)
    }
}

final class PulsingDotView: UIView {
    fileprivate let pulse = PulseLayer()

    init() {
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        layer.addSublayer(pulse.dot)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    override func layoutSubviews() {
        super.layoutSubviews()
        pulse.layout(in: bounds)
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        pulse.update(inWindow: window != nil)
    }
}
#endif
