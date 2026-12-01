// The session drawer (OT plan 180bae08): the chat's environment, session, context, cost and
// activity as quiet labelled rows. Every string arrives formatted in the `DrawerView`; this file
// only draws.

import SwiftUI

/// The drawer's sections in a column; the macOS inspector and the iOS sheet both host it.
struct ChatDrawer: View {
    let view: DrawerView

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Tokens.Space.xl) {
                if let rows = view.environment { EnvironmentSection(rows: rows) }
                if let session = view.session { SessionSection(session: session) }
                if let context = view.context { ContextSection(context: context) }
                if let cost = view.cost { CostSection(cost: cost) }
                if let activity = view.activity { ActivitySection(activity: activity) }
            }
            .padding(Tokens.Space.lg)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background(Tokens.Colors.surface)
    }
}

private struct DrawerSection<Content: View>: View {
    let title: String
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: Tokens.Space.sm) {
            Text(title.uppercased())
                .otFont(.caption, weight: .semibold)
                .foregroundStyle(Tokens.Colors.textMuted)
                .accessibilityAddTraits(.isHeader)
            content
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct DrawerRow: View {
    let label: String
    let value: String
    var strong = false

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Tokens.Space.md) {
            Text(label)
                .otFont(.caption, weight: strong ? .semibold : nil)
                .foregroundStyle(strong ? Tokens.Colors.text : Tokens.Colors.textMuted)
            Spacer(minLength: Tokens.Space.sm)
            Text(value).otFont(.caption).foregroundStyle(Tokens.Colors.text)
                .multilineTextAlignment(.trailing)
        }
    }
}

private struct EnvironmentSection: View {
    let rows: [EnvironmentRow]

    var body: some View {
        DrawerSection(title: "Environment") {
            ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                VStack(alignment: .leading, spacing: Tokens.Space.xs) {
                    HStack(spacing: Tokens.Space.sm) {
                        Text(row.name).otFont(.caption, weight: .semibold)
                            .foregroundStyle(Tokens.Colors.text)
                            .lineLimit(1)
                        Tag(text: row.kindLabel, active: false)
                        if row.isWorkingDirectory { Tag(text: "cwd", active: true) }
                    }
                    Text(row.path)
                        .otFont(.caption, design: .monospaced)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .help(row.path)
                    if let branch = row.branch {
                        Label(branch, systemImage: "arrow.triangle.branch")
                            .otFont(.caption, design: .monospaced)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}

private struct Tag: View {
    let text: String
    let active: Bool

    var body: some View {
        Text(text)
            .otFont(.caption, weight: .medium)
            .foregroundStyle(active ? Tokens.Colors.toneActive : Tokens.Colors.textMuted)
            .padding(.vertical, 1)
            .padding(.horizontal, Tokens.Space.sm)
            .background(
                (active ? Tokens.Colors.toneActive : Tokens.Colors.textMuted).opacity(0.14),
                in: Capsule()
            )
    }
}

private struct SessionSection: View {
    let session: SessionView

    var body: some View {
        DrawerSection(title: "Session") {
            DrawerRow(label: "Driver", value: session.driver)
            DrawerRow(label: "Model", value: session.model)
            if let effort = session.effort { DrawerRow(label: "Effort", value: effort) }
            DrawerRow(label: "Access", value: session.access)
            if let warning = session.warning {
                Label(warning, systemImage: "exclamationmark.triangle.fill")
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.toneWarning)
            }
        }
    }
}

private struct ContextSection: View {
    let context: ContextView

    var body: some View {
        DrawerSection(title: "Context") {
            if context.percentLabel != nil || context.amountLabel != nil {
                DrawerRow(
                    label: context.percentLabel ?? "", value: context.amountLabel ?? "", strong: true
                )
            }
            if let fraction = context.fraction {
                ProgressView(value: min(max(fraction, 0), 1))
                    .tint(Tokens.Colors.toneActive)
                    .accessibilityLabel("Context used")
            }
            ForEach(Array(context.rows.enumerated()), id: \.offset) { _, row in
                DrawerRow(label: row.label, value: row.value)
            }
        }
    }
}

private struct CostSection: View {
    let cost: CostView

    var body: some View {
        DrawerSection(title: "Cost") {
            if let last = cost.lastTurn { DrawerRow(label: "Last turn", value: last) }
            if let total = cost.total { DrawerRow(label: "This chat", value: total) }
        }
    }
}

private struct ActivitySection: View {
    let activity: ActivityView

    var body: some View {
        DrawerSection(title: "Activity") {
            ForEach(Array(activity.inFlight.enumerated()), id: \.offset) { _, call in
                HStack(spacing: Tokens.Space.sm) {
                    Circle().fill(Tokens.Colors.toneActive).frame(width: 7, height: 7)
                    Text(call.name).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1)
                    Spacer(minLength: Tokens.Space.sm)
                    Text(call.elapsedLabel).otFont(.caption).foregroundStyle(Tokens.Colors.text)
                }
            }
            if activity.running && activity.inFlight.isEmpty {
                HStack(spacing: Tokens.Space.sm) {
                    Circle().fill(Tokens.Colors.toneActive).frame(width: 7, height: 7)
                    Text("Working").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            if let label = activity.finishedLabel {
                Text(label).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            if let label = activity.queuedLabel {
                Text(label).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }
}

extension ChatView {
    /// A binding for the drawer's open state: reads the view, and sends a toggle only when the
    /// value actually differs (a presentation binding also sets its current value back).
    func drawerBinding(send: @escaping (Intent) -> Void) -> Binding<Bool> {
        let open = drawerOpen
        return Binding(get: { open }, set: { if $0 != open { send(.toggleChatDrawer) } })
    }
}

/// The toolbar button that shows or hides the drawer.
struct ChatDrawerToggle: View {
    let open: Bool
    let toggle: () -> Void

    var body: some View {
        Button(action: toggle) {
            Label(open ? "Hide session details" : "Show session details", systemImage: "sidebar.right")
        }
        .help(open ? "Hide session details" : "Show session details")
        .keyboardShortcut("d", modifiers: [.command, .shift])
    }
}
