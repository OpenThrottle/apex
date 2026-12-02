// Scheduled: the list of schedules. On the Mac it is the middle column beside a detail; on iOS it is
// the tab's root and a detail is pushed over it. Every label is display-ready from app-core.

import SwiftUI

struct ScheduledScreen: View {
    let view: ScheduledView
    let send: (Intent) -> Void
    /// The schedule open in the detail column (macOS), highlighted in the list.
    var selectedId: String?
    /// The Mac layout: opening another row replaces the detail instead of stacking on it.
    var wide = false

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .md) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                ReasonButton(
                    title: "New schedule", enabled: view.canCreate, reason: view.createDisabledReason,
                    prominent: true
                ) { send(.openScheduleEditor(scheduleId: nil)) }
                if let message = view.emptyMessage {
                    EmptyState(icon: "clock.arrow.circlepath", text: message)
                } else {
                    Card {
                        VStack(spacing: 0) {
                            ForEach(Array(view.rows.enumerated()), id: \.element.id) { index, row in
                                if index > 0 { Divider().overlay(Tokens.Colors.border) }
                                ScheduleRow(row: row, selected: row.id == selectedId, send: send) {
                                    if wide, selectedId != nil, selectedId != row.id { send(.back) }
                                    send(.openSchedule(scheduleId: row.id))
                                }
                            }
                        }
                    }
                }
            }
            .otPadding(.lg)
            .otMaxWidth(.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .overlay { if view.loading && view.rows.isEmpty { ProgressView() } }
    }
}

private struct ScheduleRow: View {
    let row: ScheduleRowView
    let selected: Bool
    let send: (Intent) -> Void
    let open: () -> Void

    var body: some View {
        OTHStack(alignment: .top, spacing: .md) {
            Button(action: open) {
                OTVStack(alignment: .leading, spacing: .xxs) {
                    Text(row.name)
                        .otFont(.body, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.text)
                        .lineLimit(1)
                    if row.approvalPending { SoftPill(text: "Needs approval", tone: .warning) }
                    Text(row.scheduleLabel)
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(2).multilineTextAlignment(.leading)
                    Text(row.nextRunLabel)
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    if let last = row.lastRun {
                        OTHStack(spacing: .sm) {
                            SoftPill(text: last.statusLabel, tone: last.tone)
                            Text(last.whenLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        if let reason = last.reason {
                            Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                                .lineLimit(2).multilineTextAlignment(.leading)
                        }
                    }
                    if let cron = row.importedCron {
                        Text("Imported cron: \(cron)").otFont(.caption, design: .monospaced)
                            .foregroundStyle(Tokens.Colors.toneWarning)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            OTVStack(alignment: .trailing, spacing: .xs) {
                Toggle("Enabled", isOn: Binding(
                    get: { row.enabled },
                    set: { send(.setScheduleEnabled(scheduleId: row.id, enabled: $0)) }
                ))
                .labelsHidden()
                .toggleStyle(.switch)
                .disabled(!row.canToggle)
                if !row.canToggle { Reason(text: row.toggleDisabledReason) }
            }
        }
        .otPadding(.md)
        .background(selected ? Tokens.Colors.toneActive.opacity(0.12) : Color.clear)
        .accessibilityElement(children: .contain)
    }
}
