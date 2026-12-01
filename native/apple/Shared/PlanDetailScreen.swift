// One plan: its fields, ordered tasks and runs, with start/cancel (each disabled with its reason).

import SwiftUI

struct PlanDetailScreen: View {
    let view: PlanDetailView
    let send: (Intent) -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Tokens.Space.lg) {
                header
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                if let doc = view.descriptionDoc {
                    MarkdownView(doc: doc)
                } else if let summary = view.summary {
                    Text(summary).font(.otBody).foregroundStyle(Tokens.Colors.text)
                }
                fields
                tasks
                runs
            }
            .padding(Tokens.Space.lg)
            .frame(maxWidth: 820, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.md) {
            HStack(alignment: .firstTextBaseline, spacing: Tokens.Space.sm) {
                Text(view.title).font(.otTitle).foregroundStyle(Tokens.Colors.text)
                Pill(text: view.statusLabel, tone: view.tone)
            }
            Text(view.subtitle).font(.otBody).foregroundStyle(Tokens.Colors.textMuted)
            ProgressBar(value: view.progress, tone: view.tone == .neutral ? .active : view.tone)
            HStack(alignment: .top, spacing: Tokens.Space.lg) {
                ActionButton(
                    title: "Run plan", enabled: view.canStartRun, reason: view.startDisabledReason,
                    prominent: true
                ) { send(.startRun) }
                ActionButton(
                    title: "Cancel run", enabled: view.canCancelRun, reason: view.cancelDisabledReason,
                    prominent: false
                ) { send(.cancelRun) }
                Spacer(minLength: 0)
            }
        }
    }

    private var fields: some View {
        Card {
            VStack(spacing: 0) {
                FieldRow(label: "Author", value: view.author)
                FieldRow(label: "Category", value: view.category)
                if let assignee = view.assignee { FieldRow(label: "Assignee", value: assignee) }
                if let repository = view.repository { FieldRow(label: "Repository", value: repository) }
                FieldRow(label: "Created", value: formatDate(ms: view.createdAtMs))
                FieldRow(label: "Updated", value: formatDate(ms: view.updatedAtMs), last: true)
            }
        }
    }

    private var tasks: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.sm) {
            SectionHeader(text: "Tasks", count: view.tasks.count)
            Card {
                VStack(spacing: 0) {
                    ForEach(Array(view.tasks.enumerated()), id: \.element.id) { index, task in
                        if index > 0 { Divider().overlay(Tokens.Colors.border) }
                        Button { send(.openTask(planId: view.planId, taskId: task.id)) } label: {
                            TaskDetailRow(index: index + 1, task: task)
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
    }

    private var runs: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.sm) {
            SectionHeader(text: "Runs", count: view.runs.count)
            if view.runs.isEmpty {
                Text("No runs yet.").font(.otBody).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                Card {
                    VStack(spacing: 0) {
                        ForEach(Array(view.runs.enumerated()), id: \.element.id) { index, run in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            Button { send(.openRun(planId: view.planId, runId: run.id)) } label: {
                                RunRow(run: run)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
        }
    }
}

private struct ActionButton: View {
    let title: String
    let enabled: Bool
    let reason: String?
    let prominent: Bool
    let action: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.xs) {
            if prominent {
                Button(title, action: action)
                    .buttonStyle(.borderedProminent)
                    .tint(Tokens.Colors.toneActive)
                    .disabled(!enabled)
            } else {
                Button(title, role: .destructive, action: action)
                    .buttonStyle(.bordered)
                    .disabled(!enabled)
            }
            if !enabled, let reason {
                Text(reason)
                    .font(.otCaption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .frame(maxWidth: 220, alignment: .leading)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

/// A label and its value, as one row of a fields card.
struct FieldRow: View {
    let label: String
    let value: String
    var last = false

    var body: some View {
        VStack(spacing: 0) {
            HStack(alignment: .firstTextBaseline) {
                Text(label).font(.otBody).foregroundStyle(Tokens.Colors.textMuted)
                Spacer(minLength: Tokens.Space.lg)
                Text(value).font(.otBody).foregroundStyle(Tokens.Colors.text)
                    .multilineTextAlignment(.trailing)
                    .textSelection(.enabled)
            }
            .padding(.vertical, Tokens.Space.sm)
            .padding(.horizontal, Tokens.Space.md)
            if !last { Divider().overlay(Tokens.Colors.border) }
        }
    }
}

private struct TaskDetailRow: View {
    let index: Int
    let task: TaskDetailRowView

    var body: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.xs + 2) {
            HStack(alignment: .firstTextBaseline, spacing: Tokens.Space.sm) {
                Text("\(index)")
                    .font(.ot(Tokens.FontSize.caption, weight: .semibold))
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .frame(minWidth: 16, alignment: .trailing)
                StatusDot(tone: task.tone, active: task.isActive)
                Text(task.title).font(.otBody).foregroundStyle(Tokens.Colors.text)
                Spacer(minLength: Tokens.Space.sm)
                Text(task.statusLabel)
                    .font(.ot(Tokens.FontSize.caption, weight: .semibold))
                    .foregroundStyle(task.tone.color)
                Image(systemName: "chevron.right")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(Tokens.Colors.textMuted)
            }
            if let excerpt = task.descriptionExcerpt {
                Text(excerpt)
                    .font(.otCaption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(3)
            }
            HStack(spacing: Tokens.Space.sm) {
                if let category = task.category { SoftPill(text: category, tone: .neutral) }
                if let wave = task.wave { SoftPill(text: "wave \(wave)", tone: .neutral) }
            }
        }
        .padding(.vertical, Tokens.Space.sm)
        .padding(.horizontal, Tokens.Space.md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }
}

private struct RunRow: View {
    let run: RunRowView

    var body: some View {
        HStack(spacing: Tokens.Space.sm) {
            StatusDot(tone: run.tone, active: run.isActive)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: Tokens.Space.sm) {
                    Text(run.statusLabel)
                        .font(.ot(Tokens.FontSize.body, weight: .semibold))
                        .foregroundStyle(run.tone.color)
                    Text([run.driver, run.model].compactMap { $0 }.joined(separator: " · "))
                        .font(.otBody).foregroundStyle(Tokens.Colors.text)
                }
                Text(detail).font(.otCaption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
            }
            Spacer(minLength: Tokens.Space.sm)
            Image(systemName: "chevron.right")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(Tokens.Colors.textMuted)
        }
        .padding(.vertical, Tokens.Space.sm)
        .padding(.horizontal, Tokens.Space.md)
        .contentShape(Rectangle())
    }

    private var detail: String {
        var parts: [String] = []
        if let branch = run.branch { parts.append(branch) }
        if let pr = run.prNumber { parts.append("PR #\(pr)") }
        if let reason = run.settledReason { parts.append(reason) }
        parts.append(formatDate(ms: run.createdAtMs))
        return parts.joined(separator: " · ")
    }
}
