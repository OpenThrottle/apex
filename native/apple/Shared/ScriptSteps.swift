// The `OT_APP_SCRIPT` driver's helpers for profiling (`cargo xtask profile-app`, OT plan f7745a8b):
// typing steps that expand into one step per keystroke, steps that only touch view-local state
// (a scroll position, the terminal panel's height) and reach their view by notification, and the
// signposts Instruments shows for each push.

import Foundation
import os

enum ScriptSteps {
    /// The gap between two typed characters: faster than a person, slower than one frame per push.
    static let keystrokeMs = 120

    /// `OT_APP_SCRIPT` steps that a view, not the model, carries out.
    static let scroll = Notification.Name("ai.openthrottle.script.scroll")
    static let panelHeight = Notification.Name("ai.openthrottle.script.panelHeight")

    /// Expand each typing step into one step per keystroke, a `sleep:` between them, so each
    /// character is its own intent and its own push, as typing is.
    static func expand(_ steps: [String]) -> [String] {
        steps.flatMap { step -> [String] in
            let typing: [(prefix: String, each: String, first: [String])] = [
                ("type:", "draft:", []),
                ("filtertype:", "titlefilter:", []),
                ("palettetype:", "commanderquery:", ["opencommander", "sleep:\(keystrokeMs)"]),
            ]
            guard let kind = typing.first(where: { step.hasPrefix($0.prefix) }) else { return [step] }
            let text = Array(step.dropFirst(kind.prefix.count))
            var out = kind.first
            for end in text.indices {
                if end > 0 { out.append("sleep:\(keystrokeMs)") }
                out.append(kind.each + String(text[...end]))
            }
            return out
        }
    }

    /// The notification and its value for a step a view carries out, or `nil` for a model step.
    static func localHook(_ step: String) -> (name: Notification.Name, value: String)? {
        if step.hasPrefix("scroll:") { return (scroll, String(step.dropFirst(7))) }
        if step.hasPrefix("panel:") { return (panelHeight, String(step.dropFirst(6))) }
        return nil
    }
}

/// Signposts for Instruments (the Points of Interest and os_signpost instruments): an event per
/// pushed `AppView` as it reaches Swift, an interval for handing it to the model on the main actor,
/// and once a second the number of pushes in that second.
enum Signposts {
    static let signposter = OSSignposter(subsystem: "ai.openthrottle.apex", category: .pointsOfInterest)
    private static let counter = PushCounter()

    /// A view arrived from app-core (on the listener's thread, after its lift).
    static func pushed() {
        signposter.emitEvent("push")
        if let count = counter.tick() {
            signposter.emitEvent("pushes/s", "\(count)")
        }
    }
}

/// Counts pushes and reports the count once per elapsed second.
private final class PushCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var windowStart = Date()
    private var count = 0

    /// The number of pushes in the second just ended, when this push starts a new one.
    func tick() -> Int? {
        lock.lock()
        defer { lock.unlock() }
        count += 1
        let now = Date()
        guard now.timeIntervalSince(windowStart) >= 1 else { return nil }
        let finished = count
        count = 0
        windowStart = now
        return finished
    }
}
