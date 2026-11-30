// The live plan run: status, start/cancel, tasks and the streaming log.

import SwiftUI

struct RunScreen: View {
    let view: RunView
    let send: (Intent) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.md) {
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
        .padding(Tokens.Space.lg)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.sm) {
            Text(view.title).font(.otTitle).foregroundStyle(Tokens.Colors.text)
            HStack(spacing: Tokens.Space.sm) {
                Pill(text: view.runStatusLabel, tone: view.runTone)
                Pill(text: view.isLive ? "Live" : "Offline", tone: view.isLive ? .success : .warning)
                Text(view.subtitle).font(.otBody).foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(1)
            }
            if let detail = view.runDetail {
                Text(detail).font(.otCaption).foregroundStyle(Tokens.Colors.textMuted)
            }
            HStack(alignment: .top, spacing: Tokens.Space.md) {
                VStack(alignment: .leading, spacing: Tokens.Space.xs) {
                    Button("Run plan") { send(.startRun) }
                        .buttonStyle(.borderedProminent)
                        .tint(Tokens.Colors.toneActive)
                        .disabled(!view.canStart)
                    Reason(text: view.canStart ? nil : view.startDisabledReason)
                }
                VStack(alignment: .leading, spacing: Tokens.Space.xs) {
                    Button("Cancel run", role: .destructive) { send(.cancelRun) }
                        .buttonStyle(.bordered)
                        .disabled(!view.canCancel)
                    Reason(text: view.canCancel ? nil : view.cancelDisabledReason)
                }
            }
        }
    }
}

private struct TaskRow: View {
    let task: TaskRowView

    var body: some View {
        HStack(spacing: Tokens.Space.sm) {
            StatusDot(tone: task.tone, active: task.isActive)
            Text(task.title)
                .font(.otBody)
                .foregroundStyle(Tokens.Colors.text)
                .lineLimit(1)
                .truncationMode(.tail)
            Spacer()
            Text(task.statusLabel)
                .font(.ot(Tokens.FontSize.caption, weight: .semibold))
                .foregroundStyle(task.tone.color)
        }
        .padding(.vertical, Tokens.Space.sm)
        .padding(.horizontal, Tokens.Space.md)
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
            .font(.system(size: Tokens.FontSize.mono, design: .monospaced))
            .padding(.vertical, Tokens.Space.sm)
            .padding(.horizontal, Tokens.Space.md)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .defaultScrollAnchor(.bottom)
        .background(Tokens.Colors.logBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
    }
}
