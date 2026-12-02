// One schedule: its timing, configuration, prompt and run history. A run row opens its chat in
// the Chats tab.

import SwiftUI

struct ScheduleDetailScreen: View {
    let view: ScheduleDetailView
    let send: (Intent) -> Void
    /// The Mac layout selects a chat in its own column; the phone pushes one.
    var wide = false

    var body: some View {
        if view.notFound {
            EmptyState(icon: "clock.arrow.circlepath", text: "This schedule no longer exists.")
                .frame(maxHeight: .infinity)
        } else {
            ScrollView {
                OTVStack(alignment: .leading, spacing: .lg) {
                    if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                    header
                    configuration
                    promptCard
                    runs
                }
                .otPadding(.lg)
                .otMaxWidth(.reading, alignment: .leading)
                .frame(maxWidth: .infinity)
            }
            .confirmationDialog(
                "Delete schedule", isPresented: Binding(
                    get: { view.confirmingDelete },
                    set: { if !$0 && view.confirmingDelete { send(.cancelDeleteSchedule) } }
                ), titleVisibility: .visible
            ) {
                Button("Delete", role: .destructive) { send(.confirmDeleteSchedule) }
            } message: {
                Text(view.deleteConfirmMessage)
            }
        }
    }

    private var header: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            OTHStack(spacing: .md) {
                Text(view.name).otFont(.title).foregroundStyle(Tokens.Colors.text)
                if view.working || view.loading { ProgressView().controlSize(.small) }
                OTSpacer(minLength: .sm)
                OTVStack(alignment: .trailing, spacing: .xxs) {
                    Toggle("Enabled", isOn: Binding(
                        get: { view.enabled },
                        set: { send(.setScheduleEnabled(scheduleId: view.scheduleId, enabled: $0)) }
                    ))
                    .toggleStyle(.switch)
                    .otFont(.body)
                    .disabled(!view.canToggle)
                    if !view.canToggle { Reason(text: view.toggleDisabledReason) }
                }
            }
            Text(view.description).otFont(.body).foregroundStyle(Tokens.Colors.text)
            OTHStack(spacing: .md) {
                SoftPill(text: view.nextRunLabel, tone: view.enabled ? .active : .neutral)
                if let last = view.lastRunLabel {
                    Text(last).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            if let createdBy = view.createdByLabel {
                Text(createdBy).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if let note = view.approvalNote {
                Banner(text: note, tone: .warning)
            }
            if let note = view.importedNote {
                Banner(text: note, tone: .warning)
            }
            if let cron = view.importedCron {
                Text("Original cron: \(cron)").otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
            }
            OTHStack(alignment: .top, spacing: .lg) {
                if view.approvalPending {
                    ReasonButton(
                        title: "Approve", enabled: view.canApprove, reason: view.approveDisabledReason,
                        prominent: true
                    ) { send(.approveSchedule) }
                }
                ReasonButton(
                    title: "Run now", enabled: view.canRunNow, reason: view.runNowDisabledReason,
                    prominent: true
                ) { send(.runScheduleNow) }
                ReasonButton(title: "Edit", enabled: view.canEdit, reason: view.editDisabledReason) {
                    send(.openScheduleEditor(scheduleId: view.scheduleId))
                }
                ReasonButton(
                    title: "Duplicate", enabled: view.canDuplicate, reason: view.duplicateDisabledReason
                ) { send(.duplicateSchedule) }
                OTVStack(alignment: .leading, spacing: .xs) {
                    Button("Delete", role: .destructive) { send(.deleteSchedule) }
                        .buttonStyle(.bordered)
                        .disabled(!view.canDelete)
                    if !view.canDelete { Reason(text: view.deleteDisabledReason) }
                }
                OTSpacer(minLength: .xxs)
            }
        }
    }

    private var configurationRows: [(String, String, String?)] {
        var rows: [(String, String, String?)] = [
            ("Where it runs", view.repositoryName, nil),
            ("Workspace", view.workspaceLabel, view.workspaceDetail),
            ("Destination", view.destinationLabel, nil),
            ("Agent", view.driverName, "\(view.modelLabel) · \(view.effortLabel)"),
            ("Access", view.accessLabel, nil),
        ]
        if !view.allowedCommands.isEmpty {
            rows.append(("Allowed commands", view.allowedCommands.joined(separator: "\n"), nil))
        }
        rows += [
            ("If a run is missed", view.misfireLabel, nil),
            ("Timeout", view.timeoutLabel, nil),
            ("Time zone", view.timezone, nil),
            ("Runs on", view.runsOn, nil),
        ]
        return rows
    }

    private var configuration: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            SectionHeader(text: "Configuration")
            Card {
                VStack(spacing: 0) {
                    let rows = configurationRows
                    ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                        if index > 0 { Divider().overlay(Tokens.Colors.border) }
                        OTHStack(alignment: .top, spacing: .md) {
                            Text(row.0).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                                .frame(width: 150, alignment: .leading)
                            OTVStack(alignment: .leading, spacing: .xxs) {
                                Text(row.1).otFont(.body).foregroundStyle(Tokens.Colors.text)
                                if let detail = row.2 {
                                    Text(detail).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                                }
                            }
                            OTSpacer(minLength: .xxs)
                        }
                        .otPadding(.vertical, .sm)
                        .otPadding(.horizontal, .md)
                    }
                }
            }
        }
    }

    private var promptCard: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            SectionHeader(text: "Prompt")
            Card {
                Text(view.prompt)
                    .otFont(.body).foregroundStyle(Tokens.Colors.text)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .otPadding(.md)
            }
        }
    }

    private var runs: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            SectionHeader(text: "Runs", count: view.runs.isEmpty ? nil : view.runs.count)
            if let message = view.runsEmptyMessage, view.runs.isEmpty {
                Text(message).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                Card {
                    VStack(spacing: 0) {
                        ForEach(Array(view.runs.enumerated()), id: \.element.id) { index, run in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            RunRow(run: run, send: send, wide: wide)
                        }
                    }
                }
            }
            if view.runsLoading { ProgressView().controlSize(.small) }
            if view.hasMoreRuns {
                Button("Load more") { send(.loadMoreScheduleRuns) }
                    .buttonStyle(.bordered).disabled(!view.canLoadMoreRuns)
            }
        }
    }
}

private struct RunRow: View {
    let run: ScheduleRunRowView
    let send: (Intent) -> Void
    let wide: Bool

    private var label: some View {
        OTHStack(alignment: .top, spacing: .md) {
            StatusDot(tone: run.tone, active: run.open).otPadding(.top, .xs)
            OTVStack(alignment: .leading, spacing: .xxs) {
                OTHStack(spacing: .sm) {
                    Text(run.statusLabel).otFont(.body, weight: .semibold).foregroundStyle(run.tone.color)
                    Text(run.triggerLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                Text([run.whenLabel, run.durationLabel, run.costLabel].compactMap { $0 }.joined(separator: " · "))
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                if let reason = run.reason {
                    Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        .multilineTextAlignment(.leading)
                }
                if let path = run.checkoutPath {
                    Text(path).otFont(.caption, design: .monospaced)
                        .foregroundStyle(Tokens.Colors.textMuted).lineLimit(1).truncationMode(.middle)
                }
            }
            OTSpacer(minLength: .sm)
            if run.canOpenChat {
                Image(systemName: "chevron.right")
                    .otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .otPadding(.md)
        .contentShape(Rectangle())
    }

    var body: some View {
        if run.canOpenChat, let chatId = run.chatId {
            Button { send(wide ? .selectChat(chatId: chatId) : .openChat(chatId: chatId)) } label: { label }
                .buttonStyle(.plain)
        } else {
            label
        }
    }
}
