// The transcript's folded activity (OT plan 01a2344c): a group of thoughts and tool calls as one quiet
// summary line that opens to a bordered step list, a resolved question or permission as one line that
// opens to its card, and the footer under a message. app-core words and counts everything (verbs,
// elapsed labels, notes, tones, which cards are open); these views only draw it and send the toggles.

import SwiftUI

/// Notes that a toggle just happened, so the thread leaves its scroll position alone while the
/// opened or closed rows change the content's height.
@MainActor @Observable
final class ScrollHold {
    static let shared = ScrollHold()
    private(set) var active = false
    private var release: Task<Void, Never>?

    /// Call with every intent a view sends; only the open/close toggles hold the scroll.
    func note(_ intent: Intent) {
        switch intent {
        case .toggleActivityGroup, .toggleActivityStep, .toggleAllActivityGroups, .toggleResolvedCard:
            break
        default:
            return
        }
        active = true
        release?.cancel()
        release = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(700))
            if !Task.isCancelled { self?.active = false }
        }
    }
}

/// `send`, noting toggles for the scroll hold first.
@MainActor
func holdingScroll(_ send: @escaping (Intent) -> Void) -> (Intent) -> Void {
    { intent in
        ScrollHold.shared.note(intent)
        send(intent)
    }
}

// MARK: - Activity group

struct ActivityGroupRow: View {
    let group: ActivityGroupView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            header
            if group.open {
                OTVStack(alignment: .leading, spacing: .xxs) {
                    ForEach(Array(group.steps.enumerated()), id: \.element.id) { index, step in
                        if index > 0 { Divider().overlay(Tokens.Colors.border) }
                        ActivityStepRow(groupId: group.id, step: step, send: send)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .overlay(
                    RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border, lineWidth: 1)
                )
                .clipShape(RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            }
        }
    }

    private var header: some View {
        Button { send(.toggleActivityGroup(groupId: group.id)) } label: {
            OTHStack(spacing: .sm) {
                Image(systemName: group.open ? "chevron.down" : "chevron.right")
                    .imageScale(.small)
                    .frame(width: 12)
                    .accessibilityHidden(true)
                if group.running { StatusDot(tone: .active, active: true) }
                Text(group.verb).otFont(.caption, weight: .medium)
                if let elapsed = group.elapsedLabel { Text("\u{b7} \(elapsed)").otFont(.caption) }
                if !group.counts.isEmpty {
                    Text("\u{b7} " + group.counts.map(\.label).joined(separator: ", ")).otFont(.caption)
                        .lineLimit(1)
                }
                OTSpacer(minLength: .sm)
                if let failure = group.failure {
                    Text(failure.note)
                        .otFont(.caption)
                        .foregroundStyle(group.tone == .danger ? Tokens.Colors.toneDanger : Tokens.Colors.toneWarning)
                        .lineLimit(1)
                }
            }
            .foregroundStyle(Tokens.Colors.textMuted)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        // A closed group reads as its summary; the state is announced separately.
        .accessibilityLabel(group.summary)
        .accessibilityValue(group.open ? "Expanded" : "Collapsed")
        .accessibilityHint(group.open ? "Collapses the steps" : "Expands the steps")
        #if os(macOS)
        .help(group.summary)
        #endif
    }
}

private struct ActivityStepRow: View {
    let groupId: String
    let step: ActivityStepView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Button { send(.toggleActivityStep(groupId: groupId, stepId: step.id)) } label: {
                OTHStack(spacing: .sm) {
                    Text(step.kindLabel)
                        .otFont(.caption, weight: .medium)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .frame(minWidth: 44, alignment: .leading)
                    Text(step.target)
                        .otFont(step.kind == .thought ? .caption : .mono)
                        .foregroundStyle(Tokens.Colors.text)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    OTSpacer(minLength: .sm)
                    if let note = step.resultNote {
                        Text(note).otFont(.caption).foregroundStyle(step.tone.color).lineLimit(1)
                    }
                    if let duration = step.durationLabel {
                        Text(duration).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(
                [step.kindLabel, step.target, step.resultNote, step.durationLabel]
                    .compactMap { $0 }.joined(separator: ", ")
            )
            .accessibilityValue(step.open ? "Expanded" : "Collapsed")
            if step.open { detail }
        }
        .otPadding(.vertical, .xs)
        .otPadding(.horizontal, .md)
    }

    @ViewBuilder
    private var detail: some View {
        switch step.detail {
        case let .thought(text):
            CodeBlock(title: nil, text: text, tone: nil)
        case let .tool(call):
            OTVStack(alignment: .leading, spacing: .sm) {
                // A command's input is the target the row already shows; an edit's input is the
                // diff excerpt.
                if call.output == nil || step.kind == .edit || step.kind == .other {
                    CodeBlock(title: nil, text: call.input, tone: nil)
                }
                if let output = call.output {
                    CodeBlock(title: nil, text: output, tone: call.isError ? .danger : nil)
                }
            }
        }
    }
}

// MARK: - Live line

/// The group in flight in the newest turn, if any: its live line replaces the phase text.
func liveActivityGroup(_ view: ChatView) -> ActivityGroupView? {
    guard let turn = view.turns.last else { return nil }
    for item in turn.items.reversed() {
        if case let .activity(group) = item, group.live != nil { return group }
    }
    return nil
}

struct LiveActivityLine: View {
    let group: ActivityGroupView
    let live: ActivityLiveView
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .sm) {
            StatusDot(tone: .active, active: true)
            Text(live.verb).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
            Text(live.target)
                .otFont(.mono)
                .foregroundStyle(Tokens.Colors.textMuted)
                .lineLimit(1)
                .truncationMode(.middle)
            Text("step \(live.stepNumber) \u{b7} \(live.elapsedLabel)")
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
                .lineLimit(1)
                .fixedSize()
            Button(group.open ? "Hide steps" : "Show steps") {
                send(.toggleActivityGroup(groupId: group.id))
            }
            .buttonStyle(.borderless)
            .otFont(.caption)
            .accessibilityValue(group.open ? "Expanded" : "Collapsed")
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(live.line)
    }
}

// MARK: - Resolved cards

/// A settled permission request or question: one line that opens to the full card.
struct ResolvedCardRow<Body: View>: View {
    let id: String
    let icon: String
    let line: String
    let open: Bool
    let send: (Intent) -> Void
    @ViewBuilder let content: () -> Body

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Button { send(.toggleResolvedCard(cardId: id)) } label: {
                Label {
                    Text(line).otFont(.caption).lineLimit(1)
                } icon: {
                    Image(systemName: icon)
                }
                .foregroundStyle(Tokens.Colors.textMuted)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(line)
            .accessibilityValue(open ? "Expanded" : "Collapsed")
            if open {
                OTVStack(alignment: .leading, spacing: .sm, content: content)
                    .otPadding(.md)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            }
        }
    }
}

extension PermissionOutcome {
    var mark: (verb: String, icon: String) {
        switch self {
        case .allowed: ("Allowed", "checkmark")
        case .allowedByRule: ("Allowed by rule", "checkmark")
        case .allowedBySchedule: ("Allowed by the schedule", "checkmark")
        case .denied: ("Denied", "minus.circle")
        case .cancelled: ("Cancelled", "stop.circle")
        case .interrupted: ("Interrupted", "clock")
        }
    }
}

extension QuestionOutcome {
    var icon: String {
        switch self {
        case .answered: "checkmark"
        case .declined: "minus.circle"
        case .cancelled: "stop.circle"
        case .interrupted: "clock"
        }
    }
}

// MARK: - Message footer

/// Under a sent message: when it was sent, then Rewind to here and Copy. Quiet until the message is
/// hovered on the Mac; always shown on the phone, which has no hover.
struct MessageFooter: View {
    let turn: TurnView
    let send: (Intent) -> Void
    @State private var hovering = false

    var body: some View {
        OTHStack(spacing: .md) {
            OTSpacer(minLength: .xl)
            Text(turn.timeLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            RewindActionButton(turn: turn, send: send)
            Button(turn.copyLabel) { send(.copyText(text: turn.prompt, label: "message")) }
                .buttonStyle(.borderless)
                .otFont(.caption)
        }
        #if os(macOS)
        .opacity(hovering ? 1 : 0.55)
        .onHover { hovering = $0 }
        #endif
    }
}
