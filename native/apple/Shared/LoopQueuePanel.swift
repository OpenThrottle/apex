// The Loop queue panel (app-core's `LoopQueuePanelView`): the plans queued to run one after another
// as a stack of branches. Before the loop starts it holds plan cards, a drop target, settings and
// Start; mid-run it shows progress segments, done cards with their Draft PR, the running card with
// View run, and Pause and Stop (Stop asks first). Every change is `Intent.loopQueue(input:)`; a
// drag is only a shortcut for one of them. Without a pointer, each card has move up, move down and
// remove buttons and keys (Option+Up, Option+Down, Delete), and a plan row's ⋯ menu adds a plan.

import SwiftUI

/// What a drag carries: a plan row from the list, or a card already in the queue.
enum LoopDrag {
    private static let plan = "plan:"
    private static let card = "card:"

    static func payload(plan id: String) -> String { plan + id }
    static func payload(card id: String) -> String { card + id }
    static func plan(_ payload: String) -> String? { payload.hasPrefix(plan) ? String(payload.dropFirst(plan.count)) : nil }
    static func card(_ payload: String) -> String? { payload.hasPrefix(card) ? String(payload.dropFirst(card.count)) : nil }
}

struct LoopQueuePanelContent: View {
    let panel: LoopQueuePanelView
    let send: (Intent) -> Void
    /// A sheet on a narrow window: the header's button closes it instead of collapsing the column.
    let sheet: Bool
    let onHide: () -> Void

    private let scale = OTScale()

    private func queue(_ input: LoopQueueInput) { send(.loopQueue(input: input)) }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            header
            ScrollView {
                OTVStack(alignment: .leading, spacing: .md) {
                    if panel.planCount > 0 {
                        Text(panel.summary).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        LoopSegments(segments: panel.segments)
                    }
                    stack
                    if panel.canClearFinished {
                        Button("Clear finished") { queue(.clearFinished) }
                    }
                    LoopSettings(settings: panel.settings, queue: queue)
                    actions
                }
            }
        }
        .otPadding(.md)
        .frame(maxHeight: .infinity, alignment: .top)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Loop queue")
        .confirmationDialog(
            panel.confirmStop?.heading ?? "",
            // The model closes it: confirming or cancelling is an intent, and dismissing the
            // dialog by itself must not send a second one.
            isPresented: Binding(get: { panel.confirmStop != nil }, set: { _ in }),
            titleVisibility: .visible
        ) {
            if let confirm = panel.confirmStop {
                Button(confirm.confirmLabel, role: .destructive) { queue(.confirmStop) }
                Button(confirm.cancelLabel, role: .cancel) { queue(.cancelStop) }
            }
        } message: {
            if let confirm = panel.confirmStop { Text(confirm.message) }
        }
    }

    private var header: some View {
        OTHStack(spacing: .sm) {
            Text("Loop queue").otFont(.headline).accessibilityAddTraits(.isHeader)
            if let label = panel.statusLabel { SoftPill(text: label, tone: panel.tone) }
            OTSpacer(minLength: .sm)
            Button(action: onHide) {
                Image(systemName: sheet ? "xmark" : "chevron.right")
                    .otFont(.caption, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(sheet ? "Close" : "Hide the loop queue")
            .accessibilityLabel(sheet ? "Close the loop queue" : "Hide the loop queue")
        }
    }

    private var stack: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            OTHStack(spacing: .sm) {
                Circle().stroke(Tokens.Colors.border).frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                Text(panel.baseLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            .accessibilityElement(children: .combine)
            ForEach(panel.cards, id: \.planId) { card in
                LoopCard(card: card, queue: queue, send: send)
            }
            // Past the rail, so the target lines up with the cards (Dioxus `.lq-rail-gap`).
            OTHStack(alignment: .top, spacing: .sm) {
                Color.clear.frame(width: scale(.lg))
                LoopDropTarget(label: panel.dropLabel, hint: panel.emptyHint, canAdd: panel.canAdd, queue: queue)
            }
            Divider().otPadding(.top, .xs)
        }
    }

    @ViewBuilder private var actions: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            switch panel.phase {
            case .running, .pausing:
                OTHStack(spacing: .sm) {
                    if panel.phase == .pausing {
                        LoopButton(action: panel.start, style: .plain) { queue(.start) }
                    } else {
                        LoopButton(action: panel.pause, style: .plain) { queue(.pause) }
                    }
                    LoopButton(action: panel.stop, style: .danger) { queue(.requestStop) }
                }
            case .paused:
                OTHStack(spacing: .sm) {
                    LoopButton(action: panel.start, style: .primary) { queue(.start) }
                    LoopButton(action: panel.stop, style: .danger) { queue(.requestStop) }
                }
            case .building, .stopped:
                LoopButton(action: panel.start, style: .primary) { queue(.start) }
            }
        }
    }
}

// MARK: - Actions

private struct LoopButton: View {
    enum Style { case primary, plain, danger }

    let action: LoopActionView
    let style: Style
    let run: () -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            // Every action spans the panel (or its share of a row), as in the Dioxus panel.
            switch style {
            case .primary where action.enabled:
                Button(action: run) { wide }.buttonStyle(.borderedProminent).tint(OTTheme.toneActive)
            case .primary:
                // A tinted prominent button still reads as live when disabled in a key window.
                Button(action: run) { wide }.buttonStyle(.bordered)
            case .plain:
                Button(action: run) { wide }.buttonStyle(.bordered)
            case .danger:
                Button(role: .destructive, action: run) { wide }.buttonStyle(.bordered)
            }
            if !action.enabled { Reason(text: action.reason) }
        }
        .disabled(!action.enabled)
        .help(action.reason ?? "")
        .accessibilityHint(action.reason ?? "")
    }

    private var wide: some View {
        Text(action.label).frame(maxWidth: .infinity)
    }
}

// MARK: - Segments

/// Lays its subviews in a row, each as wide as its `loopWeight`.
private struct WeightedRow: Layout {
    let gap: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        CGSize(width: proposal.width ?? 0, height: subviews.map { $0.sizeThatFits(.unspecified).height }.max() ?? 0)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let weights = subviews.map { max(CGFloat($0[LoopWeightKey.self]), 1) }
        let total = weights.reduce(0, +)
        let room = max(0, bounds.width - gap * CGFloat(max(subviews.count - 1, 0)))
        var x = bounds.minX
        for (subview, weight) in zip(subviews, weights) {
            let width = room * weight / max(total, 1)
            subview.place(at: CGPoint(x: x, y: bounds.minY), proposal: ProposedViewSize(width: width, height: bounds.height))
            x += width + gap
        }
    }
}

private struct LoopWeightKey: LayoutValueKey {
    static let defaultValue: UInt32 = 1
}

private extension LoopCardState {
    var color: Color {
        switch self {
        case .done: Tokens.Colors.toneSuccess
        case .running: OTTheme.toneActive
        case .failed: Tokens.Colors.toneDanger
        case .skipped: Tokens.Colors.textMuted
        case .queued: Tokens.Colors.border
        }
    }
}

/// One segment per plan, as wide as its tasks, filled by its progress.
private struct LoopSegments: View {
    let segments: [LoopSegmentView]
    private let scale = OTScale()

    var body: some View {
        WeightedRow(gap: scale(.xxs)) {
            ForEach(segments, id: \.planId) { segment in
                Capsule()
                    .fill(Tokens.Colors.border)
                    .frame(height: scale(.xs))
                    .overlay(alignment: .leading) {
                        GeometryReader { geometry in
                            Capsule()
                                .fill(segment.state.color)
                                .frame(width: geometry.size.width * CGFloat(max(0, min(1, segment.progress))))
                        }
                    }
                    .layoutValue(key: LoopWeightKey.self, value: segment.weight)
            }
        }
        .frame(height: scale(.xs))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(segments.map(\.label).joined(separator: ", "))
    }
}

// MARK: - Cards

private struct LoopCard: View {
    let card: LoopCardView
    let queue: (LoopQueueInput) -> Void
    let send: (Intent) -> Void
    @Environment(\.openURL) private var openURL
    @State private var dropTargeted = false
    private let scale = OTScale()

    var body: some View {
        OTHStack(alignment: .top, spacing: .sm) {
            node
            content
        }
    }

    private var node: some View {
        ZStack {
            Circle().fill(card.state == .queued ? Color.clear : card.state.color)
            Circle().stroke(card.state.color)
            if card.state == .done {
                Image(systemName: "checkmark").otFont(.micro, weight: .bold).foregroundStyle(.white)
            } else {
                Text("\(card.number)")
                    .otFont(.micro, weight: .semibold)
                    .foregroundStyle(card.state == .queued ? Tokens.Colors.textMuted : .white)
            }
        }
        .frame(width: scale(.lg), height: scale(.lg))
        .accessibilityHidden(true)
    }

    private var content: some View {
        Card {
            OTHStack(alignment: .top, spacing: .sm) {
                OTVStack(alignment: .leading, spacing: .xs) {
                    Text(card.title)
                        .otFont(.body, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.text)
                        .lineLimit(2)
                    OTHStack(spacing: .sm) {
                        Text(card.status).otFont(.caption).foregroundStyle(card.tone.color)
                        if let label = card.prLabel {
                            if let link = card.prUrl, let url = URL(string: link) {
                                Button(label) { openURL(url) }.buttonStyle(.borderless).help(link)
                            } else {
                                Text(label).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                            }
                        }
                        if card.state == .running, let runId = card.runId {
                            Button("View run") { send(.openRun(planId: card.planId, runId: runId)) }
                                .buttonStyle(.borderless)
                        }
                    }
                    if let progress = card.progress {
                        ProgressBar(value: progress, tone: .active)
                    }
                    if let reason = card.failure {
                        Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
                    }
                    Text(card.stackNote).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                OTSpacer(minLength: .xs)
                if card.reorderable {
                    OTHStack(spacing: .xs) {
                        iconButton("arrow.up", "Move \(card.title) up", enabled: card.canMoveUp) {
                            queue(.moveUp(planId: card.planId))
                        }
                        iconButton("arrow.down", "Move \(card.title) down", enabled: card.canMoveDown) {
                            queue(.moveDown(planId: card.planId))
                        }
                        iconButton("xmark", "Remove \(card.title) from the queue", enabled: card.canRemove) {
                            queue(.remove(planId: card.planId))
                        }
                    }
                } else if card.canRetry {
                    Button("Retry") { queue(.retry(planId: card.planId)) }
                        .accessibilityLabel("Queue \(card.title) again")
                }
            }
            .otPadding(.sm)
        }
        .overlay {
            if dropTargeted {
                RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(OTTheme.toneActive, lineWidth: 2)
            }
        }
        .modifier(CardDrag(card: card))
        .dropDestination(for: String.self) { items, _ in
            guard card.reorderable else { return false }
            // A card moves before this one; a plan row joins the queue before it.
            if let id = items.compactMap(LoopDrag.card).first {
                queue(.move(planId: id, before: card.planId))
                return true
            }
            if let id = items.compactMap(LoopDrag.plan).first {
                queue(.addBefore(planId: id, before: card.planId))
                return true
            }
            return false
        } isTargeted: { dropTargeted = card.reorderable && $0 }
        .focusable(card.reorderable)
        .onKeyPress(keys: [.upArrow, .downArrow, .delete, .deleteForward]) { press in
            switch press.key {
            case .upArrow where press.modifiers.contains(.option) && card.canMoveUp:
                queue(.moveUp(planId: card.planId))
            case .downArrow where press.modifiers.contains(.option) && card.canMoveDown:
                queue(.moveDown(planId: card.planId))
            case .delete where card.canRemove, .deleteForward where card.canRemove:
                queue(.remove(planId: card.planId))
            default:
                return .ignored
            }
            return .handled
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("\(card.number). \(card.title), \(card.status), \(card.stackNote)")
    }

    private func iconButton(
        _ symbol: String, _ label: String, enabled: Bool, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .otFont(.caption, weight: .semibold)
                .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .disabled(!enabled)
        .help(label)
        .accessibilityLabel(label)
    }
}

/// A queued card can be dragged; a running or finished one cannot.
private struct CardDrag: ViewModifier {
    let card: LoopCardView

    func body(content: Content) -> some View {
        if card.reorderable {
            content.draggable(LoopDrag.payload(card: card.planId)).panExcluded()
        } else {
            content
        }
    }
}

// MARK: - Drop target

/// The end of the stack: a plan dropped here joins the queue, a card dropped here moves last.
private struct LoopDropTarget: View {
    let label: String
    let hint: String?
    let canAdd: Bool
    let queue: (LoopQueueInput) -> Void
    @State private var targeted = false

    private let scale = OTScale()

    var body: some View {
        OTVStack(spacing: .xs) {
            Image(systemName: "plus").font(.system(size: scale(20), weight: .semibold))
            Text(label).otFont(.body, weight: .semibold)
            if let hint {
                Text(hint).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .foregroundStyle(OTTheme.toneActive)
        .multilineTextAlignment(.center)
        .frame(maxWidth: .infinity, minHeight: scale(96))
        .otPadding(.lg)
        .background(
            OTTheme.toneActive.opacity(targeted ? Tokens.Opacity.hover : Tokens.Opacity.selection),
            in: RoundedRectangle(cornerRadius: Tokens.Radius.md)
        )
        .overlay {
            RoundedRectangle(cornerRadius: Tokens.Radius.md)
                .strokeBorder(
                    OTTheme.toneActive,
                    style: targeted ? StrokeStyle(lineWidth: 1) : StrokeStyle(lineWidth: 1, dash: [4, 3])
                )
        }
            .dropDestination(for: String.self) { items, _ in
                for item in items {
                    if let id = LoopDrag.plan(item), canAdd {
                        queue(.add(planId: id))
                        return true
                    }
                    if let id = LoopDrag.card(item) {
                        queue(.move(planId: id, before: nil))
                        return true
                    }
                }
                return false
            } isTargeted: { targeted = $0 }
    }
}

// MARK: - Settings

/// Switches and pickers before the loop runs; a read-only summary (with the keep-awake line) while
/// it does.
private struct LoopSettings: View {
    let settings: LoopSettingsView
    let queue: (LoopQueueInput) -> Void
    private let scale = OTScale()

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            if let keepAwake = settings.keepAwake {
                ForEach(settings.summary, id: \.self) { line in
                    Text(line).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                Text(keepAwake).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                labelled("On failure") {
                    OTDropdown(
                        selection: Binding(
                            get: { settings.skipOnFailure ? "skip" : "stop" },
                            set: { queue(.setSkipOnFailure(skip: $0 == "skip")) }
                        ),
                        options: [
                            OTChoice(id: "stop", label: "Stop the loop"),
                            OTChoice(id: "skip", label: "Skip the plan and go on"),
                        ]
                    )
                }
                labelled("Run with") {
                    OTDropdown(
                        selection: Binding(
                            get: { settings.drivers.first(where: \.selected)?.id ?? "" },
                            set: { queue(.setDriver(driver: $0)) }
                        ),
                        options: settings.drivers.map {
                            OTChoice(id: $0.id, label: $0.label, enabled: $0.canSelect, help: $0.disabledReason)
                        },
                        placeholder: ""
                    )
                }
                labelled("Model") { choiceDropdown(settings.models) { queue(.setModel(model: $0)) } }
                labelled("Effort") { choiceDropdown(settings.efforts) { queue(.setEffort(effort: $0)) } }
                Toggle("Stack each plan on the one before", isOn: Binding(
                    get: { settings.stack }, set: { queue(.setStack(stack: $0)) }
                ))
                .toggleStyle(OTCheckboxToggleStyle())
                if let reason = settings.disabledReason {
                    Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
        }
        .disabled(settings.keepAwake == nil && !settings.editable)
        .help(settings.disabledReason ?? "")
    }

    /// One label column and one control width, so the four dropdowns line up.
    private func labelled<Control: View>(_ label: String, @ViewBuilder control: () -> Control) -> some View {
        OTHStack(spacing: .sm) {
            Text(label).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                .lineLimit(1)
                .frame(width: scale(72), alignment: .leading)
            control().frame(maxWidth: .infinity)
        }
    }

    /// The empty id is "Automatic" (no override).
    private func choiceDropdown(
        _ choices: [ChoiceView], pick: @escaping (String?) -> Void
    ) -> some View {
        OTDropdown(
            selection: Binding(
                get: { choices.first(where: \.selected)?.id ?? "" },
                set: { pick($0.isEmpty ? nil : $0) }
            ),
            options: choices.map { OTChoice(id: $0.id, label: $0.label) }
        )
    }
}
