// The thread's properties column (OT plan 180bae08, then the threads UX round): the Share actions,
// the properties (status, project, agent, access, context, started, branch with Copy branch), the
// work in OpenThrottle, the changed files, child agents, keys, environment, cost, activity and
// project actions, as quiet labelled rows. Every string arrives formatted in the `DrawerView`;
// this file only draws.

import SwiftUI

/// The drawer's sections in a column; the macOS inspector and the iOS sheet both host it.
struct ChatDrawer: View {
    let view: DrawerView
    /// The chat's "Copy …" actions, a first section when there are any.
    var copy: [CopyActionView] = []
    /// Where a row's action goes: an Agents row opens its chat.
    var send: (Intent) -> Void = { _ in }

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .xl) {
                if !copy.isEmpty { ShareSection(actions: copy, send: send) }
                if let properties = view.properties { ThreadPropertiesSection(properties: properties, send: send) }
                if let agents = view.agents { AgentsSection(rows: agents, send: send) }
                if let keys = view.properties?.keys, !keys.isEmpty {
                    PropertyRows(title: "Keys", rows: keys, send: send)
                }
                if let rows = view.environment { EnvironmentSection(rows: rows) }
                // The properties' Agent and Access rows say what the session section does.
                if view.properties == nil, let session = view.session { SessionSection(session: session) }
                if let context = view.context { ContextSection(context: context) }
                if let cost = view.cost { CostSection(cost: cost) }
                if let activity = view.activity { ActivitySection(activity: activity) }
                #if os(macOS)
                if let actions = view.actions { ActionsSection(rows: actions, send: send) }
                #endif
            }
            .otPadding(.lg)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background(Tokens.Colors.surface)
    }
}

/// The chat's copy actions (a link to the thread, its id, ...).
private struct ShareSection: View {
    let actions: [CopyActionView]
    let send: (Intent) -> Void

    var body: some View {
        DrawerSection(title: "Share") {
            WrapLayout(spacing: OTScale()(.sm)) {
                ForEach(actions, id: \.label) { action in
                    Button(action.label) { send(.copyText(text: action.text, label: action.toastLabel)) }
                        .buttonStyle(.bordered)
                        .help(action.text)
                }
            }
        }
    }
}

/// The properties column's top: the thread's rows, its branch, the work in OpenThrottle and the
/// changed files, each file opening the changes at it.
private struct ThreadPropertiesSection: View {
    let properties: ThreadPropertiesView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            PropertyRows(title: "Properties", rows: properties.rows, send: send)
            if let warning = properties.warning { Banner(text: warning, tone: .warning) }
            if let branch = properties.branch {
                OTHStack(spacing: .sm) {
                    Label(branch.branch, systemImage: "arrow.triangle.branch")
                        .otFont(.caption, design: .monospaced)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .help(branch.branch)
                    OTSpacer(minLength: .sm)
                    Button(branch.copy.label) { send(branch.copy.intent) }
                        .otLinkButton()
                        .otFont(.caption)
                }
            }
        }
        PropertyRows(title: "Work in OpenThrottle", rows: properties.work, send: send)
        if !properties.files.isEmpty {
            DrawerSection(title: "Changed files") {
                ForEach(properties.files, id: \.path) { file in
                    Button { send(file.intent) } label: {
                        OTHStack(spacing: .sm) {
                            Text(file.path)
                                .otFont(.mono)
                                .foregroundStyle(Tokens.Colors.text)
                                .lineLimit(1)
                                .truncationMode(.middle)
                            OTSpacer(minLength: .sm)
                            Text("+\(file.additions)").otFont(.caption).foregroundStyle(Tokens.Colors.toneSuccess)
                            Text("\u{2212}\(file.deletions)").otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .help("Review \(file.path)")
                }
                if let review = properties.review {
                    Button(review.label) { send(review.intent) }
                        .otLinkButton()
                        .otFont(.caption)
                }
            }
        }
        if !properties.allowed.isEmpty {
            DrawerSection(title: "Allowed in this thread") {
                ForEach(properties.allowed, id: \.ruleId) { rule in
                    OTHStack(spacing: .sm) {
                        Text(rule.label)
                            .otFont(.mono)
                            .foregroundStyle(Tokens.Colors.text)
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .help(rule.label)
                        OTSpacer(minLength: .sm)
                        Button(rule.revoke.label) { send(rule.revoke.intent) }
                            .otLinkButton()
                            .otFont(.caption)
                            .accessibilityLabel("Revoke \(rule.label)")
                    }
                }
            }
        }
    }
}

private struct DrawerSection<Content: View>: View {
    let title: String
    @ViewBuilder var content: Content

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Text(title)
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
        OTHStack(alignment: .firstTextBaseline, spacing: .md) {
            Text(label)
                .otFont(.caption, weight: strong ? .semibold : nil)
                .foregroundStyle(strong ? Tokens.Colors.text : Tokens.Colors.textMuted)
            OTSpacer(minLength: .sm)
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
                OTVStack(alignment: .leading, spacing: .xs) {
                    OTHStack(spacing: .sm) {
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
            .foregroundStyle(active ? OTTheme.toneActive : Tokens.Colors.textMuted)
            .otPadding(.vertical, .xxs)
            .otPadding(.horizontal, .sm)
            .background(
                (active ? OTTheme.toneActive : Tokens.Colors.textMuted).opacity(Tokens.Opacity.selection),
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
                    .tint(OTTheme.toneActive)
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
            if let total = cost.total { DrawerRow(label: "This thread", value: total) }
        }
    }
}

private struct ActivitySection: View {
    let activity: ActivityView

    var body: some View {
        DrawerSection(title: "Activity") {
            ForEach(Array(activity.inFlight.enumerated()), id: \.offset) { _, call in
                OTHStack(spacing: .sm) {
                    Circle().fill(OTTheme.toneActive).frame(width: 7, height: 7)
                    Text(call.name).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1)
                    OTSpacer(minLength: .sm)
                    Text(call.elapsedLabel).otFont(.caption).foregroundStyle(Tokens.Colors.text)
                }
            }
            if activity.running && activity.inFlight.isEmpty {
                OTHStack(spacing: .sm) {
                    Circle().fill(OTTheme.toneActive).frame(width: 7, height: 7)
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

    private var control: Control { open ? .hideSessionDetails : .showSessionDetails }

    var body: some View {
        Button(action: toggle) {
            Label(controlLabel(control: control), systemImage: "sidebar.right")
        }
        .help(controlTooltip(control: control, mac: true))
        #if os(iOS)
        // On the Mac the View menu carries ⌘I.
        .keyboardShortcut("i", modifiers: .command)
        #endif
    }
}

/// The chats this chat's agent delegated (plan 01a2344c), each opening its thread.
private struct AgentsSection: View {
    let rows: [ChildAgentRowView]
    let send: (Intent) -> Void

    var body: some View {
        DrawerSection(title: "Agents") {
            ForEach(rows, id: \.chatId) { row in
                Button { send(openChatIntent(row.chatId)) } label: {
                    OTVStack(alignment: .leading, spacing: .xxs) {
                        OTHStack(alignment: .firstTextBaseline, spacing: .md) {
                            Text(row.title)
                                .otFont(.caption, weight: .semibold)
                                .foregroundStyle(Tokens.Colors.text)
                                .lineLimit(1)
                            OTSpacer(minLength: .sm)
                            Label {
                                Text(row.stateLabel).otFont(.caption)
                            } icon: {
                                Circle().fill(row.tone.color).frame(width: 6, height: 6)
                            }
                            .foregroundStyle(Tokens.Colors.text)
                        }
                        Text(row.detail)
                            .otFont(.caption, design: .monospaced)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .lineLimit(1)
                        if let outcome = row.outcome {
                            Text(outcome).otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Open \(row.title)")
            }
        }
    }
}

#if os(macOS)
/// The repository's project actions with where each stands in this thread's checkout (plan
/// 69db36ec). Run starts one in a terminal; on a running one it shows its terminal.
private struct ActionsSection: View {
    let rows: [ActionRunRowView]
    let send: (Intent) -> Void

    var body: some View {
        DrawerSection(title: "Actions") {
            ForEach(rows, id: \.actionId) { row in
                OTHStack(alignment: .top, spacing: .md) {
                    OTVStack(alignment: .leading, spacing: .xxs) {
                        OTHStack(spacing: .sm) {
                            Text(row.name)
                                .otFont(.caption, weight: .semibold)
                                .foregroundStyle(Tokens.Colors.text)
                                .lineLimit(1)
                            if let hint = row.shortcutHint { KeyChip(text: hint) }
                        }
                        Text(row.command)
                            .otFont(.caption, design: .monospaced)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .lineLimit(1)
                            .truncationMode(.tail)
                            .help(row.command)
                        if let label = row.stateLabel {
                            OTHStack(spacing: .sm) {
                                StatusDot(tone: row.tone, active: row.state == .running)
                                Text(label).otFont(.caption).foregroundStyle(Tokens.Colors.text)
                            }
                        }
                        if !row.canRun, let reason = row.runDisabledReason {
                            Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    Button(row.state == .running ? "Show" : "Run") {
                        send(.runAction(actionId: row.actionId))
                    }
                    .controlSize(.small)
                    .disabled(!row.canRun)
                    .help(row.runDisabledReason ?? "")
                }
            }
        }
    }
}
#endif
