// The scheduled-run worktrees on Settings → Worktrees (plan 9be2c046): every per-run worktree a
// schedule's runs left, by schedule, with its size, run and whether it has uncommitted or unpushed
// work. It decides nothing: app-core's `ScheduledWorktreesView` carries every label, flag and the
// confirmation text, and each control sends a `ScheduledWorktreeInput`. Removing a worktree with
// work in it asks in its own row first.

import SwiftUI

struct ScheduledWorktreesSettingsSection: View {
    let view: ScheduledWorktreesView
    let send: (Intent) -> Void

    private func input(_ input: ScheduledWorktreeInput) { send(.scheduledWorktrees(input: input)) }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            SettingsSectionHeading(view.title)
            Text(view.note)
                .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let notice = view.notice { Banner(text: notice, tone: .success) }
            OTHStack(spacing: .sm) {
                Button("Refresh") { input(.refresh) }.disabled(view.loading)
                Button(view.removeCleanLabel) { input(.removeClean) }
                    .disabled(!view.canRemoveClean)
                Button(view.pruneLabel) { input(.pruneBranches) }
                    .disabled(!view.canPrune)
                if view.busy || view.loading { ProgressView().controlSize(.small) }
                Spacer(minLength: 0)
            }
            .help(view.disabledReason ?? "")
            if let summary = view.summary {
                Text(summary).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
            }
            if let message = view.emptyMessage {
                Text(message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            ForEach(view.groups, id: \.scheduleId) { group in
                OTVStack(alignment: .leading, spacing: .xs) {
                    Text(group.title).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                    Text(group.subtitle).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    SettingsCard {
                        ForEach(group.rows, id: \.checkoutId) { row in
                            WorktreeRow(row: row, input: input)
                        }
                    }
                }
            }
        }
        .otPadding(.vertical, .xs)
        .frame(maxWidth: .infinity, alignment: .leading)
        .listRowBackground(Color.clear)
        .listRowInsets(EdgeInsets())
    }
}

private struct WorktreeRow: View {
    let row: ScheduledWorktreeRowView
    let input: (ScheduledWorktreeInput) -> Void

    private var runLine: String {
        let at = Date(timeIntervalSince1970: TimeInterval(row.runAtMs) / 1000)
            .formatted(Date.FormatStyle(date: .abbreviated, time: .shortened))
        return "Run \(at) · \(row.runStatusLabel) · \(row.sizeLabel)"
    }

    var body: some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            OTHStack(alignment: .center, spacing: .lg) {
                OTVStack(alignment: .leading, spacing: .xs) {
                    Text(row.title)
                        .otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
                        .textSelection(.enabled)
                    Text("\(row.repository) · \(row.path)")
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        .textSelection(.enabled)
                    Text(runLine).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    if let message = row.confirmMessage {
                        Banner(text: message, tone: .warning)
                    }
                }
                OTSpacer(minLength: .md)
                SoftPill(text: row.stateLabel, tone: row.stateTone)
                if row.confirming {
                    Button(row.confirmLabel, role: .destructive) {
                        input(.confirm(checkoutId: row.checkoutId))
                    }
                    Button("Cancel") { input(.cancelConfirm) }
                } else {
                    Button(row.removeLabel) { input(.remove(checkoutId: row.checkoutId)) }
                        .disabled(!row.canRemove)
                        .help(row.removeDisabledReason ?? "")
                }
            }
            .otPadding(.vertical, .md)
            .otPadding(.horizontal, .lg)
        }
    }
}
