// One task of a plan: its fields, summary and requirements, with steps to its neighbours.

import SwiftUI

struct TaskDetailScreen: View {
    let view: TaskDetailView
    let send: (Intent) -> Void
    @Environment(\.otCommanderOpen) private var commanderOpen
    /// Whether the chat dock's text field has focus: ← / → then move its caret and Esc collapses the
    /// dock, so the screen's shortcuts stand down.
    @State private var dockFocused = false

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) {
                header
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                if let doc = view.descriptionDoc {
                    MarkdownView(doc: doc, references: view.references) { send(.openReference(id: $0)) }
                }
                if let summary = view.summary {
                    OTVStack(alignment: .leading, spacing: .sm) {
                        SectionHeader(text: "Summary")
                        Text(summary)
                            .otFont(.body)
                            .foregroundStyle(Tokens.Colors.text)
                            .textSelection(.enabled)
                    }
                }
                steps
            }
            .otPadding(.lg)
            .otMaxWidth(.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .chatDock(view.dock, focused: $dockFocused, send: send)
        .background { shortcuts }
        .detailInspector(open: view.inspectorOpen, send: send) {
            fields
            Button("Copy task id") { send(.copyText(text: view.taskId, label: "task id")) }
                .buttonStyle(.bordered)
            requirements
        }
    }

    /// ← / → step to the previous / next task and Esc goes back to the plan. Hidden buttons rather
    /// than `.onKeyPress`, so the keys work without focusing the screen first, on macOS and with an
    /// iPad or iPhone hardware keyboard. Each matches the bare key only, so a held modifier passes
    /// through, and they stand down while the commander's search field is over the screen or the chat dock's field has focus. The
    /// arrows send a direction and capture no task id: stepping replaces the route in place, the
    /// screen keeps its identity, and SwiftUI keeps the first action it registered for a shortcut,
    /// so a captured id kept → on task 2. app-core resolves the step (wrapping at the ends) from the
    /// task on screen; a one-task plan has no buttons.
    private var shortcuts: some View {
        ZStack {
            if canStep {
                Button("Previous task") { send(.stepTask(direction: .previous)) }
                    .keyboardShortcut(.leftArrow, modifiers: [])
                Button("Next task") { send(.stepTask(direction: .next)) }
                    .keyboardShortcut(.rightArrow, modifiers: [])
            }
            Button("Back to the plan") { send(.back) }
                .keyboardShortcut(.escape, modifiers: [])
        }
        .disabled(commanderOpen || dockFocused)
        .opacity(0)
        .frame(width: 0, height: 0)
        .accessibilityHidden(true)
    }

    /// Whether the plan has another task to step to (app-core names one either side, wrapping).
    private var canStep: Bool { view.previousTaskId != nil || view.nextTaskId != nil }

    private func open(_ taskId: String) {
        send(.openTask(planId: view.planId, taskId: taskId))
    }

    private var header: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(view.planTitle).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
                StatusDot(tone: view.tone, active: view.isActive)
                Text(view.title).otFont(.title).foregroundStyle(Tokens.Colors.text)
                if !view.statusLabel.isEmpty { Pill(text: view.statusLabel, tone: view.tone) }
            }
            if !view.position.isEmpty {
                Text(view.position).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }

    private var rows: [(String, String)] {
        var rows: [(String, String)] = []
        if let category = view.category { rows.append(("Category", category)) }
        if let assignee = view.assignee { rows.append(("Assignee", assignee)) }
        if let wave = view.wave { rows.append(("Wave", "\(wave)")) }
        if let skill = view.skill { rows.append(("Skill", skill)) }
        if view.createdAtMs > 0 {
            rows.append(("Created", formatDate(ms: view.createdAtMs)))
            rows.append(("Updated", formatDate(ms: view.updatedAtMs)))
        }
        if let completed = view.completedAtMs { rows.append(("Completed", formatDate(ms: completed))) }
        return rows
    }

    @ViewBuilder private var fields: some View {
        let rows = rows
        if !rows.isEmpty || view.parentTaskId != nil {
            Card {
                VStack(spacing: 0) {
                    ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                        FieldRow(label: row.0, value: row.1, last: index == rows.count - 1 && view.parentTaskId == nil)
                    }
                    if let parentId = view.parentTaskId {
                        Button { open(parentId) } label: {
                            HStack {
                                Text("Split from").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                                OTSpacer(minLength: .lg)
                                Text(view.parentTaskTitle ?? "Another task")
                                    .otFont(.body).foregroundStyle(Tokens.Colors.text)
                                Image(systemName: "chevron.right")
                                    .otFont(.caption, weight: .semibold)
                                    .foregroundStyle(Tokens.Colors.textMuted)
                            }
                            .otPadding(.vertical, .sm)
                            .otPadding(.horizontal, .md)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
    }

    private var requirements: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            SectionHeader(text: "Requirements", count: view.requirements.count)
            if view.requirements.isEmpty {
                Text("No requirements recorded.").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                Card {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(Array(view.requirements.enumerated()), id: \.offset) { index, requirement in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
                                Image(systemName: "checkmark.circle")
                                    .otFont(.caption)
                                    .foregroundStyle(Tokens.Colors.textMuted)
                                Text(requirement)
                                    .otFont(.body)
                                    .foregroundStyle(Tokens.Colors.text)
                                    .textSelection(.enabled)
                                Spacer(minLength: 0)
                            }
                            .otPadding(.vertical, .sm)
                            .otPadding(.horizontal, .md)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder private var steps: some View {
        if canStep {
            HStack {
                Button { send(.stepTask(direction: .previous)) } label: {
                    Label("Previous task", systemImage: "chevron.left")
                }
                .buttonStyle(.bordered)
                Spacer(minLength: 0)
                Button { send(.stepTask(direction: .next)) } label: {
                    Label("Next task", systemImage: "chevron.right").labelStyle(TrailingIcon())
                }
                .buttonStyle(.bordered)
            }
        }
    }
}

/// A label with its icon after the title.
private struct TrailingIcon: LabelStyle {
    func makeBody(configuration: Configuration) -> some View {
        OTHStack(spacing: .xs) {
            configuration.title
            configuration.icon
        }
    }
}
