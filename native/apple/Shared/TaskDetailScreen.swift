// One task of a plan, in three panes: the shared task rail with the plan's progress strip on the
// left; in the centre the title and meta, the description, the Requirements and Builds on cards and
// the Output / Summary / Messages panel; the properties and their keys in the inspector on the
// right. The title-bar toolbar (breadcrumb, N of M stepper, Copy id, status menu) is drawn from
// `AppView.toolbar` by `RouteToolbar`, so this screen draws only its body. Every label, count,
// enabled state and empty message comes from app-core's `TaskDetailView`; nothing is decided here.

import SwiftUI

struct TaskDetailScreen: View {
    let view: TaskDetailView
    let send: (Intent) -> Void
    @Environment(\.otCommanderOpen) private var commanderOpen
    /// Whether the chat dock's text field has focus: the keys then belong to it (← / → move its
    /// caret, Esc collapses the dock, K and J are letters), so the screen's shortcuts stand down.
    @State private var dockFocused = false

    private let scale = OTScale()

    var body: some View {
        GeometryReader { geometry in
            // The centre column needs room beside the rail; below this the rail is a sheet.
            let wide = geometry.size.width >= scale(.list) * 2.25
            TaskRailLayout(
                view: view.rail, title: "Tasks", wide: wide,
                open: Binding(get: { view.railOpen }, set: { send(.setTaskRailOpen(open: $0)) }),
                onSelect: open,
                head: { progressHead },
                main: { centre(wide: wide) }
            )
        }
        .background { shortcuts }
        .detailInspector(open: view.inspectorOpen, send: send) {
            PropertyRows(title: "Properties", rows: view.properties, send: send)
            PropertyRows(title: "Keys", rows: view.keys, send: send)
        }
    }

    private func open(_ taskId: String) {
        send(.openTask(planId: view.planId, taskId: taskId))
    }

    // MARK: Keys

    /// K / ← step to the previous task, J / → to the next and Esc goes back to the plan: the keys
    /// the Dioxus screen listens for. Hidden buttons rather than `.onKeyPress`, so they work
    /// without focusing the screen first, on macOS and with an iPad or iPhone hardware keyboard.
    /// Each matches the bare key only, and they stand down while the commander's search field is
    /// over the screen or the chat dock's field has focus. They send a direction and capture no
    /// task id: stepping replaces the route in place, the screen keeps its identity, and SwiftUI
    /// keeps the first action it registered for a shortcut, so a captured id kept → on task 2.
    /// A button exists only when app-core named that neighbour.
    private var shortcuts: some View {
        ZStack {
            if view.stepper?.prevId != nil {
                Button("Previous task") { send(.stepTask(direction: .previous)) }
                    .keyboardShortcut(.leftArrow, modifiers: [])
                Button("Previous task") { send(.stepTask(direction: .previous)) }
                    .keyboardShortcut("k", modifiers: [])
            }
            if view.stepper?.nextId != nil {
                Button("Next task") { send(.stepTask(direction: .next)) }
                    .keyboardShortcut(.rightArrow, modifiers: [])
                Button("Next task") { send(.stepTask(direction: .next)) }
                    .keyboardShortcut("j", modifiers: [])
            }
            Button("Back to the plan") { send(.back) }
                .keyboardShortcut(.escape, modifiers: [])
        }
        .disabled(commanderOpen || dockFocused)
        .opacity(0)
        .frame(width: 0, height: 0)
        .accessibilityHidden(true)
    }

    // MARK: Rail head

    /// "Plan tasks", the progress note and the bar, above the rail's rows.
    private var progressHead: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                Text("Plan tasks").otFont(.caption, weight: .semibold)
                OTSpacer(minLength: .sm)
                Text(view.progressLabel).otFont(.caption)
            }
            .foregroundStyle(Tokens.Colors.textMuted)
            ProgressBar(value: view.progress, tone: .success)
        }
        .otPadding(.sm)
        .accessibilityElement(children: .combine)
    }

    // MARK: Centre

    private func centre(wide: Bool) -> some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                header(wide: wide)
                if let doc = view.descriptionDoc {
                    MarkdownView(doc: doc, references: view.references) { send(.openReference(id: $0)) }
                }
                cards
                TaskPanel(planId: view.planId, panel: view.panel, send: send)
            }
            .otPadding(.lg)
            .otMaxWidth(.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
            .panToScroll()
        }
        .chatDock(view.dock, focused: $dockFocused, send: send)
    }

    private func header(wide: Bool) -> some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
                if !wide {
                    Button("Tasks") { send(.setTaskRailOpen(open: true)) }.buttonStyle(.bordered)
                }
                Text(view.title)
                    .otFont(.title)
                    .foregroundStyle(Tokens.Colors.text)
                    .textSelection(.enabled)
            }
            if !view.meta.isEmpty || view.updatedAtMs > 0 {
                OTHStack(spacing: .sm) {
                    ForEach(Array(view.meta.enumerated()), id: \.offset) { _, item in Text(item) }
                    if view.updatedAtMs > 0 { Text("Updated \(formatDate(ms: view.updatedAtMs))") }
                }
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }

    // MARK: Cards

    private var cards: some View {
        // One block per card, each the full width, so long requirements and titles wrap.
        OTVStack(alignment: .leading, spacing: .md) {
            requirements
            buildsOn
        }
    }

    private var requirements: some View {
        TaskCard(title: "Requirements") {
            if view.requirements.isEmpty {
                Text(view.requirementsEmpty).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                ForEach(Array(view.requirements.enumerated()), id: \.offset) { _, requirement in
                    OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
                        Image(systemName: "checkmark.circle")
                            .otFont(.caption)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .accessibilityHidden(true)
                        Text(requirement)
                            .otFont(.body)
                            .foregroundStyle(Tokens.Colors.text)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
        }
    }

    private var buildsOn: some View {
        TaskCard(title: "Builds on") {
            if view.buildsOn.isEmpty {
                Text(view.buildsOnEmpty).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            ForEach(view.buildsOn, id: \.id) { earlier in
                Button { open(earlier.id) } label: {
                    OTHStack(spacing: .sm) {
                        Circle().fill(earlier.tone.color)
                            .frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                        Text("\(earlier.number) · \(earlier.title)")
                            .otFont(.body)
                            .foregroundStyle(Tokens.Colors.text)
                            .multilineTextAlignment(.leading)
                            .fixedSize(horizontal: false, vertical: true)
                        OTSpacer(minLength: .sm)
                        Text(earlier.statusLabel)
                            .otFont(.caption)
                            .foregroundStyle(earlier.tone.color)
                            .lineLimit(1)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
    }
}

/// A titled card of rows.
private struct TaskCard<Content: View>: View {
    let title: String
    @ViewBuilder let content: Content

    var body: some View {
        Card {
            OTVStack(alignment: .leading, spacing: .sm) {
                Text(title).otFont(.headline).foregroundStyle(Tokens.Colors.text)
                    .accessibilityAddTraits(.isHeader)
                content
            }
            .otPadding(.md)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(title)
    }
}

/// The tabbed Output / Summary / Messages panel.
private struct TaskPanel: View {
    let planId: String
    let panel: TaskPanelView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            OTHStack(spacing: .md) {
                UnderlineTabs(label: "Task panel", tabs: panel.tabs) { index in
                    if let tab = taskTabAt(index: UInt32(index)) { send(.setTaskTab(tab: tab)) }
                }
                Button("Open the full run") { send(.openRun(planId: planId, runId: nil)) }
                    .otLinkButton()
                    .otFont(.caption)
            }
            if let error = panel.error { Banner(text: error, tone: .danger) }
            switch panel.tab {
            case .output: output
            case .summary: summary
            case .messages: messages
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Task output")
    }

    @ViewBuilder private var output: some View {
        if let notice = panel.outputNotice {
            PanelNotice(notice: notice, send: send)
        } else if panel.output.isEmpty {
            empty(panel.loading ? "Loading output…" : "No output.")
        } else {
            OTLazyVStack(alignment: .leading, spacing: .xxs) {
                if panel.outputHidden > 0 {
                    Text("… \(panel.outputHidden) earlier lines")
                        .otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                }
                ForEach(Array(panel.output.enumerated()), id: \.offset) { _, line in
                    Text(attributed(line))
                        .otFont(.mono)
                        .foregroundStyle(Tokens.Colors.text)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .otPadding(.md)
            .background(Tokens.Colors.logBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        }
    }

    @ViewBuilder private var summary: some View {
        if let text = panel.summary {
            Text(text).otFont(.body).foregroundStyle(Tokens.Colors.text).textSelection(.enabled)
        } else {
            empty("No summary yet. The agent writes one when it finishes the task.")
        }
    }

    @ViewBuilder private var messages: some View {
        if panel.messages.isEmpty {
            empty("No plan messages were delivered to this task.")
        } else {
            ForEach(Array(panel.messages.enumerated()), id: \.offset) { _, message in
                Card {
                    OTVStack(alignment: .leading, spacing: .xs) {
                        OTHStack(spacing: .sm) {
                            Text(message.kindLabel).otFont(.caption, weight: .semibold)
                            OTSpacer(minLength: .sm)
                            Text(formatDate(ms: message.deliveredAtMs ?? message.createdAtMs))
                        }
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        Text(message.body)
                            .otFont(.body)
                            .foregroundStyle(Tokens.Colors.text)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .otPadding(.md)
                }
            }
        }
    }

    private func empty(_ text: String) -> some View {
        Text(text).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
    }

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

/// Why the output is empty, and the way out when there is one.
private struct PanelNotice: View {
    let notice: PanelNoticeView
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(alignment: .center, spacing: .md) {
            Circle().fill(notice.tone.color).frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
            OTVStack(alignment: .leading, spacing: .xxs) {
                Text(notice.title).otFont(.body, weight: .semibold).foregroundStyle(notice.tone.color)
                Text(notice.message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            OTSpacer(minLength: .sm)
            if let action = notice.action {
                Button(action.label) { send(action.intent) }
                    .buttonStyle(.bordered)
                    .disabled(!action.isEnabled)
                    .help(action.disabledReason ?? "")
            }
        }
        .otPadding(.sm)
        .background(notice.tone.color.opacity(Tokens.Opacity.selection), in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(notice.tone.color))
    }
}
