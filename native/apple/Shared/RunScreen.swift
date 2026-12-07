// The plan run: a facts strip, the shared task rail and the output grouped by task. The title-bar
// toolbar (breadcrumb, Copy output, Open worktree, Resume or Cancel) is drawn from
// `AppView.toolbar` by `RouteToolbar`, so this screen draws only its body. Every label, count and
// enabled state comes from app-core's `RunView`; nothing is decided here.

import SwiftUI

struct RunScreen: View {
    let view: RunView
    let send: (Intent) -> Void

    private let scale = OTScale()

    var body: some View {
        GeometryReader { geometry in
            let wide = geometry.size.width >= scale(.list) * 2.25
            OTVStack(alignment: .leading, spacing: .md) {
                statusRow
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                RunFacts(facts: view.facts, send: send)
                TaskRailLayout(
                    view: view.rail, title: "Tasks", wide: wide,
                    open: Binding(get: { view.railOpen }, set: { send(.setRunRailOpen(open: $0)) }),
                    onSelect: { send(.selectRunTask(taskId: $0)) }
                ) {
                    RunOutput(view: view, wide: wide, send: send)
                }
                .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.border))
                .clipShape(RoundedRectangle(cornerRadius: Tokens.Radius.md))
            }
            .otPadding(.lg)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .sheet(isPresented: Binding(
            get: { view.closeOut != nil },
            set: { if !$0 && view.closeOut != nil { send(.cancelCloseOutRun) } }
        )) {
            if let closeOut = view.closeOut { CloseOutSheet(closeOut: closeOut, send: send) }
        }
    }

    private var statusRow: some View {
        OTHStack(spacing: .sm) {
            Pill(text: view.runStatusLabel, tone: view.runTone)
            Pill(text: view.isLive ? "Live" : "Offline", tone: view.isLive ? .success : .warning)
            if view.loading {
                Text("Loading…").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            OTSpacer(minLength: .sm)
        }
    }
}

/// The strip of facts under the toolbar: progress, agent and model, branch, pull request, heartbeat.
private struct RunFacts: View {
    let facts: [FactView]
    let send: (Intent) -> Void
    private let scale = OTScale()

    /// The narrowest a fact's cell gets before the strip wraps.
    private var minimum: CGFloat { scale(.list) * 0.6 }

    var body: some View {
        if !facts.isEmpty {
            // One equal column per fact, spanning the full width; only when the window cannot fit
            // every cell at its minimum do they wrap onto more rows. The ideal width is the minimum,
            // so a long value (a branch) wraps inside its cell rather than forcing the wrap.
            ViewThatFits(in: .horizontal) {
                OTHStack(alignment: .top, spacing: .md) {
                    ForEach(Array(facts.enumerated()), id: \.offset) { _, fact in
                        Fact(fact: fact, send: send)
                            .frame(minWidth: minimum, idealWidth: minimum, maxWidth: .infinity, alignment: .topLeading)
                    }
                }
                LazyVGrid(
                    columns: [GridItem(.adaptive(minimum: minimum), spacing: scale(.md), alignment: .topLeading)],
                    alignment: .leading, spacing: scale(.sm)
                ) {
                    ForEach(Array(facts.enumerated()), id: \.offset) { _, fact in Fact(fact: fact, send: send) }
                }
            }
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Run facts")
        }
    }
}

private struct Fact: View {
    let fact: FactView
    let send: (Intent) -> Void

    private var valueColor: Color {
        if fact.tone != .neutral { return fact.tone.color }
        return fact.muted ? Tokens.Colors.textMuted : Tokens.Colors.text
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            Text(fact.label)
                .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            if let url = fact.url {
                Button(fact.value) { send(.openUrl(url: url)) }
                    .otLinkButton().otFont(.body)
            } else {
                Text(fact.value)
                    .otFont(.body, design: fact.mono ? .monospaced : .default)
                    .foregroundStyle(valueColor)
                    .textSelection(.enabled)
            }
            if let detail = fact.detail {
                Text(detail).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }
}

/// The output pane: its controls, then a block per task.
private struct RunOutput: View {
    let view: RunView
    let wide: Bool
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            controls
            ScrollViewReader { proxy in
                ScrollView {
                    OTLazyVStack(alignment: .leading, spacing: .md) {
                        if view.logHidden > 0 {
                            Text("… \(view.logHidden) earlier lines")
                                .otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        ForEach(Array(view.blocks.enumerated()), id: \.offset) { _, block in
                            OutputBlock(planId: view.planId, block: block, send: send)
                        }
                        if let message = view.outputMessage {
                            Text(message).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        Color.clear.frame(height: 1).id("bottom")
                    }
                    .otPadding(.md)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                // Short output starts at the top, as in Dioxus; Follow scrolls to the end itself.
                .onAppear { if view.follow { proxy.scrollTo("bottom", anchor: .bottom) } }
                .modifier(LeaveFollowOnScroll(follow: view.follow) { send(.setRunFollow(follow: false)) })
                // No animation mid-stream: it would run frames of its own on top of every push.
                .onChange(of: view.logLines.count) { _, _ in
                    if view.follow { proxy.scrollTo("bottom", anchor: .bottom) }
                }
                .onChange(of: view.blocks) { _, _ in
                    if view.follow { proxy.scrollTo("bottom", anchor: .bottom) }
                }
                .onChange(of: view.follow) { _, on in
                    if on { proxy.scrollTo("bottom", anchor: .bottom) }
                }
            }
            .background(Tokens.Colors.logBackground)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Run output")
    }

    private var controls: some View {
        OTHStack(spacing: .sm) {
            if !wide {
                Button("Tasks") { send(.setRunRailOpen(open: true)) }.buttonStyle(.bordered)
            }
            Text("Output").otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
            scope
            TextField("Find in output", text: Binding(get: { view.find }, set: { send(.setRunFind(query: $0)) }))
                .textFieldStyle(.roundedBorder)
                .otFont(.body)
                .accessibilityLabel("Find in output")
            if !view.find.isEmpty {
                Text("\(view.findMatches)").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            Toggle("Follow", isOn: Binding(get: { view.follow }, set: { send(.setRunFollow(follow: $0)) }))
                .toggleStyle(.button)
        }
        .otPadding(.top, .sm)
        .otPadding(.horizontal, .md)
    }

    private var scope: some View {
        OTHStack(spacing: .xxs) {
            scopeButton("All tasks", selected: !view.taskOnly, enabled: true, reason: nil, taskOnly: false)
            scopeButton(
                view.taskScopeLabel, selected: view.taskOnly, enabled: view.canScopeTask,
                reason: view.canScopeTask ? nil : "Select a task in the list", taskOnly: true
            )
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Output of")
    }

    private func scopeButton(
        _ label: String, selected: Bool, enabled: Bool, reason: String?, taskOnly: Bool
    ) -> some View {
        Button { send(.setRunTaskOnly(taskOnly: taskOnly)) } label: {
            Text(label)
                .otFont(.caption, weight: .semibold)
                .lineLimit(1)
                .otPadding(.vertical, .xxs)
                .otPadding(.horizontal, .sm)
                .foregroundStyle(selected ? Tokens.Colors.text : Tokens.Colors.textMuted)
                .background(
                    selected ? OTTheme.toneActive.opacity(Tokens.Opacity.selection) : .clear,
                    in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
                )
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .help(reason ?? "")
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// One task's output under its header; a task with none says so in the header.
private struct OutputBlock: View {
    let planId: String
    let block: OutputBlockView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                if block.taskId != nil { StatusDot(tone: block.tone, active: block.isActive) }
                if let taskId = block.taskId {
                    Button(block.heading) { send(.openTask(planId: planId, taskId: taskId)) }
                        .buttonStyle(.plain)
                        .otFont(.body, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.text)
                } else {
                    Text(block.heading).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                }
                if let empty = block.emptyLabel {
                    Text(empty).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                OTSpacer(minLength: .sm)
                if let status = block.statusLabel {
                    Text(status).otFont(.caption, weight: .semibold).foregroundStyle(block.tone.color)
                }
            }
            if let notice = block.notice { BlockNotice(notice: notice, send: send) }
            if !block.lines.isEmpty {
                OTLazyVStack(alignment: .leading, spacing: .xxs) {
                    ForEach(Array(block.lines.enumerated()), id: \.offset) { _, line in
                        Text(attributed(line))
                            .otFont(.mono)
                            .foregroundStyle(Tokens.Colors.text)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    /// The line's segments, find hits marked.
    private func attributed(_ line: OutputLineView) -> AttributedString {
        var result = AttributedString()
        for segment in line.segments {
            var part = AttributedString(segment.text)
            if segment.hit { part.backgroundColor = Tone.warning.color.opacity(0.4) }
            result += part
        }
        return result
    }
}

/// The stalled task's reason and the way to resume it.
private struct BlockNotice: View {
    let notice: BlockNoticeView
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(alignment: .center, spacing: .md) {
            OTVStack(alignment: .leading, spacing: .xxs) {
                Text(notice.title).otFont(.body, weight: .semibold).foregroundStyle(notice.tone.color)
                Text(notice.message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            OTSpacer(minLength: .sm)
            if let action = notice.action {
                Button(action.label) { send(action.intent) }
                    .buttonStyle(.bordered)
                    .disabled(action.disabledReason != nil)
                    .help(action.disabledReason ?? "")
            }
        }
        .otPadding(.sm)
        .background(notice.tone.color.opacity(Tokens.Opacity.selection), in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(notice.tone.color))
    }
}

/// The Close out run confirmation: its message, then a button per status choice.
private struct CloseOutSheet: View {
    let closeOut: CloseOutView
    let send: (Intent) -> Void
    private let scale = OTScale()

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Text(closeOut.heading).otFont(.headline).foregroundStyle(Tokens.Colors.text)
            Text(closeOut.message).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            OTHStack(spacing: .sm) {
                OTSpacer(minLength: .sm)
                Button(closeOut.cancelLabel) { send(.cancelCloseOutRun) }
                    .keyboardShortcut(.cancelAction)
                    .disabled(closeOut.closing)
                ForEach(Array(closeOut.choices.enumerated()), id: \.offset) { _, choice in
                    Button(choice.label) { send(choice.intent) }
                        .buttonStyle(.borderedProminent)
                        .tint(OTTheme.toneActive)
                        .disabled(closeOut.closing || choice.disabledReason != nil)
                        .help(choice.disabledReason ?? "")
                }
            }
        }
        .otPadding(.lg)
        .frame(minWidth: scale(.list) * 1.2)
        .presentationDetents([.medium])
    }
}

/// Scrolling up leaves Follow; only the user's scroll can move away from the bottom, so growth
/// never does. Needs the scroll-phase APIs (macOS 15, iOS 18); earlier systems leave it to the
/// Follow toggle.
private struct LeaveFollowOnScroll: ViewModifier {
    let follow: Bool
    let leave: () -> Void
    /// A drag or fling is in progress.
    @State private var userScrolling = false

    func body(content: Content) -> some View {
        if #available(macOS 15.0, iOS 18.0, *) {
            content
                .onScrollPhaseChange { _, phase in userScrolling = phase != .idle && phase != .animating }
                .onScrollGeometryChange(for: Bool.self) { geometry in
                    geometry.contentSize.height - geometry.containerSize.height - geometry.contentOffset.y
                        > Tokens.Space.lg
                } action: { _, away in
                    if away && userScrolling && follow { leave() }
                }
        } else {
            content
        }
    }
}
