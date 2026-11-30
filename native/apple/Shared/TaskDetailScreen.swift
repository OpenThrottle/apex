// One task of a plan: its fields, summary and requirements, with steps to its neighbours.

import SwiftUI

struct TaskDetailScreen: View {
    let view: TaskDetailView
    let send: (Intent) -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Tokens.Space.lg) {
                header
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                if let description = view.description {
                    Text(description)
                        .font(.otBody)
                        .foregroundStyle(Tokens.Colors.text)
                        .textSelection(.enabled)
                }
                fields
                if let summary = view.summary {
                    VStack(alignment: .leading, spacing: Tokens.Space.sm) {
                        SectionHeader(text: "Summary")
                        Text(summary)
                            .font(.otBody)
                            .foregroundStyle(Tokens.Colors.text)
                            .textSelection(.enabled)
                    }
                }
                requirements
                steps
            }
            .padding(Tokens.Space.lg)
            .frame(maxWidth: 820, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }

    private func open(_ taskId: String) {
        send(.openTask(planId: view.planId, taskId: taskId))
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.xs) {
            Text(view.planTitle).font(.otCaption).foregroundStyle(Tokens.Colors.textMuted)
            HStack(alignment: .firstTextBaseline, spacing: Tokens.Space.sm) {
                StatusDot(tone: view.tone, active: view.isActive)
                Text(view.title).font(.otTitle).foregroundStyle(Tokens.Colors.text)
                if !view.statusLabel.isEmpty { Pill(text: view.statusLabel, tone: view.tone) }
            }
            if !view.position.isEmpty {
                Text(view.position).font(.otBody).foregroundStyle(Tokens.Colors.textMuted)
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
                                Text("Split from").font(.otBody).foregroundStyle(Tokens.Colors.textMuted)
                                Spacer(minLength: Tokens.Space.lg)
                                Text(view.parentTaskTitle ?? "Another task")
                                    .font(.otBody).foregroundStyle(Tokens.Colors.text)
                                Image(systemName: "chevron.right")
                                    .font(.system(size: 11, weight: .semibold))
                                    .foregroundStyle(Tokens.Colors.textMuted)
                            }
                            .padding(.vertical, Tokens.Space.sm)
                            .padding(.horizontal, Tokens.Space.md)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
    }

    private var requirements: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.sm) {
            SectionHeader(text: "Requirements", count: view.requirements.count)
            if view.requirements.isEmpty {
                Text("No requirements recorded.").font(.otBody).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                Card {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(Array(view.requirements.enumerated()), id: \.offset) { index, requirement in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            HStack(alignment: .firstTextBaseline, spacing: Tokens.Space.sm) {
                                Image(systemName: "checkmark.circle")
                                    .font(.otCaption)
                                    .foregroundStyle(Tokens.Colors.textMuted)
                                Text(requirement)
                                    .font(.otBody)
                                    .foregroundStyle(Tokens.Colors.text)
                                    .textSelection(.enabled)
                                Spacer(minLength: 0)
                            }
                            .padding(.vertical, Tokens.Space.sm)
                            .padding(.horizontal, Tokens.Space.md)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder private var steps: some View {
        if view.previousTaskId != nil || view.nextTaskId != nil {
            HStack {
                if let previous = view.previousTaskId {
                    Button { open(previous) } label: { Label("Previous task", systemImage: "chevron.left") }
                        .buttonStyle(.bordered)
                }
                Spacer(minLength: 0)
                if let next = view.nextTaskId {
                    Button { open(next) } label: {
                        Label("Next task", systemImage: "chevron.right").labelStyle(TrailingIcon())
                    }
                    .buttonStyle(.bordered)
                }
            }
        }
    }
}

/// A label with its icon after the title.
private struct TrailingIcon: LabelStyle {
    func makeBody(configuration: Configuration) -> some View {
        HStack(spacing: Tokens.Space.xs) {
            configuration.title
            configuration.icon
        }
    }
}
