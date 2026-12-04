// The live plan run: status, start/cancel, tasks and the streaming log.

import SwiftUI

struct RunScreen: View {
    let view: RunView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            header
            ProgressBar(value: view.progress, tone: view.runTone == .neutral ? .active : view.runTone)
            if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
            Card {
                VStack(spacing: 0) {
                    ForEach(Array(view.tasks.enumerated()), id: \.element.id) { index, task in
                        if index > 0 { Divider().overlay(Tokens.Colors.border) }
                        TaskRow(task: task)
                    }
                }
            }
            LogView(lines: view.logLines, hidden: view.logHidden)
        }
        .otPadding(.lg)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }

    private var header: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Text(view.title).otFont(.title).foregroundStyle(Tokens.Colors.text)
            OTHStack(spacing: .sm) {
                Pill(text: view.runStatusLabel, tone: view.runTone)
                Pill(text: view.isLive ? "Live" : "Offline", tone: view.isLive ? .success : .warning)
                Text(view.subtitle).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(1)
            }
            if let detail = view.runDetail {
                Text(detail).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if let account = view.billedAccount {
                Label("Billed to \(account)", systemImage: "person.crop.circle")
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .textSelection(.enabled)
            }
            OTHStack(alignment: .top, spacing: .md) {
                OTVStack(alignment: .leading, spacing: .xs) {
                    Button("Run plan") { send(.startRun) }
                        .buttonStyle(.borderedProminent)
                        .tint(OTTheme.toneActive)
                        .disabled(!view.canStart)
                    Reason(text: view.canStart ? nil : view.startDisabledReason)
                }
                OTVStack(alignment: .leading, spacing: .xs) {
                    Button("Cancel run", role: .destructive) { send(.cancelRun) }
                        .buttonStyle(.bordered)
                        .disabled(!view.canCancel)
                    Reason(text: view.canCancel ? nil : view.cancelDisabledReason)
                }
                if !view.logLines.isEmpty {
                    Button("Copy output") {
                        send(.copyText(text: view.logLines.joined(separator: "\n"), label: "output"))
                    }
                    .buttonStyle(.bordered)
                }
                if let error = view.banner, view.bannerTone == .danger {
                    Button("Copy error") { send(.copyText(text: error, label: "error")) }
                        .buttonStyle(.bordered)
                }
            }
        }
    }
}

private struct TaskRow: View {
    let task: TaskRowView

    var body: some View {
        OTHStack(spacing: .sm) {
            StatusDot(tone: task.tone, active: task.isActive)
            Text(task.title)
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.text)
                .lineLimit(1)
                .truncationMode(.tail)
            Spacer()
            Text(task.statusLabel)
                .otFont(.caption, weight: .semibold)
                .foregroundStyle(task.tone.color)
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
    }
}

/// The newest lines at the bottom, kept in view as they arrive.
private struct LogView: View {
    let lines: [String]
    let hidden: UInt64

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                if hidden > 0 {
                    Text("… \(hidden) earlier lines").foregroundStyle(Tokens.Colors.textMuted)
                }
                // Identity is the absolute line number, so a sliding window re-renders only new rows.
                ForEach(Array(zip(lines.indices.map { hidden + UInt64($0) }, lines)), id: \.0) { _, line in
                    Text(line).foregroundStyle(Tokens.Colors.text)
                }
            }
            .otFont(.mono)
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .defaultScrollAnchor(.bottom)
        .background(Tokens.Colors.logBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
    }
}
