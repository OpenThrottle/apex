// The route toolbar (app-core's `RouteToolbarView`): a breadcrumb, secondary buttons, choice menus,
// a ⋯ menu, the N of M stepper and a split primary button; a thread adds a status pill after the
// breadcrumb, a diff stat and a count badge on its buttons. Every label, enabled state and disabled
// reason comes from the view; a click sends the `Intent` it carries. On macOS these are window
// toolbar items; on a compact iPhone width the secondary and more actions fold into one ⋯ menu
// and the status pill is left to the properties sheet (its Status row).

import SwiftUI

/// The toolbar's items. Put it in a `.toolbar { }` and give the screen
/// `.navigationTitle(toolbar.breadcrumb?.current ?? title)` so the iPhone title follows it.
struct RouteToolbarContent: ToolbarContent {
    let toolbar: RouteToolbarView
    let send: (Intent) -> Void
    /// Whether Esc stops a running turn (the thread's Stop button). The changes review sets it
    /// false: there Esc goes back to the conversation first.
    var escapeStops = true
    /// A menu a screen adds after the toolbar's own menus and before the primary action (the open
    /// issue's Status menu).
    var extra: AnyView?
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    private var compact: Bool { sizeClass == .compact }
    #else
    private var compact: Bool { false }
    #endif

    var body: some ToolbarContent {
        #if os(macOS)
        if let crumbs = toolbar.breadcrumb {
            ToolbarItem(placement: .navigation) {
                OTHStack(spacing: .md) {
                    BreadcrumbBar(breadcrumb: crumbs, send: send)
                    if let status = toolbar.status { ToolbarStatusPill(status: status) }
                }
                // A trailing inset to match the pill's leading one, so a long title truncates inside
                // the pill rather than running to its edge.
                .otPadding(.trailing, .sm)
            }
        }
        #endif
        ToolbarItemGroup(placement: .primaryAction) {
            if let stepper = toolbar.stepper { ToolbarStepper(stepper: stepper, send: send) }
            if compact {
                CompactActionsMenu(actions: toolbar.secondary + toolbar.more, send: send)
            } else {
                ForEach(Array(toolbar.secondary.enumerated()), id: \.offset) { _, action in
                    ToolbarActionButton(action: action, send: send)
                }
                if !toolbar.more.isEmpty { MoreMenu(entries: toolbar.more, send: send) }
            }
            ForEach(Array(toolbar.menus.enumerated()), id: \.offset) { _, menu in
                ChoiceMenu(menu: menu, send: send)
            }
            if let extra { extra }
            if let primary = toolbar.primary {
                PrimaryActionControl(primary: primary, send: send, escapeStops: escapeStops)
            }
        }
    }
}

/// Ancestors as buttons, then the current name, separated by slashes.
struct BreadcrumbBar: View {
    let breadcrumb: BreadcrumbView
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .xs) {
            ForEach(Array(breadcrumb.ancestors.enumerated()), id: \.offset) { _, crumb in
                Button(crumb.label) { send(crumb.intent) }
                    .buttonStyle(.plain)
                    .otFont(.body)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Text("/").foregroundStyle(Tokens.Colors.textMuted).accessibilityHidden(true)
            }
            Text(breadcrumb.current)
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.text)
                .lineLimit(1)
                .truncationMode(.tail)
                .layoutPriority(1)
                .accessibilityAddTraits(.isHeader)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Breadcrumb")
    }
}

/// The thread's status as a pill after the breadcrumb: its text is final and its tone colours it.
struct ToolbarStatusPill: View {
    let status: ToolbarStatusView

    var body: some View {
        SoftPill(text: status.label, tone: status.tone)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Status: \(status.label)")
    }
}

/// An action's label with its diff stat (`+88 −41`) and count badge, when it carries them.
private struct ToolbarActionLabel: View {
    let action: ToolbarActionView

    var body: some View {
        OTHStack(spacing: .xs) {
            Text(action.label)
            if let stat = action.stat {
                Text("+\(stat.additions)").foregroundStyle(Tokens.Colors.toneSuccess)
                Text("\u{2212}\(stat.deletions)").foregroundStyle(Tokens.Colors.toneDanger)
            }
            if let count = action.count {
                Text("\(count)")
                    .otFont(.caption, weight: .semibold)
                    .monospacedDigit()
                    .foregroundStyle(Tokens.Colors.onAccent)
                    .otPadding(.horizontal, .xs)
                    .background(OTTheme.toneActive, in: Capsule())
                    .accessibilityLabel("\(count) running")
            }
        }
    }
}

private struct ToolbarActionButton: View {
    let action: ToolbarActionView
    let send: (Intent) -> Void

    var body: some View {
        Button { send(action.intent) } label: {
            ToolbarActionLabel(action: action).otPadding(.horizontal, .lg)
        }
            .disabled(!action.isEnabled)
            .help(action.disabledReason ?? "")
            .accessibilityHint(action.disabledReason ?? "")
    }
}

/// Menu entries, each with its disabled reason as the tooltip.
private struct ActionEntries: View {
    let entries: [ToolbarActionView]
    let send: (Intent) -> Void

    var body: some View {
        ForEach(Array(entries.enumerated()), id: \.offset) { _, entry in
            ToolbarActionButton(action: entry, send: send)
        }
    }
}

private struct MoreMenu: View {
    let entries: [ToolbarActionView]
    let send: (Intent) -> Void

    var body: some View {
        Menu { ActionEntries(entries: entries, send: send) } label: {
            Label("More actions", systemImage: "ellipsis")
        }
        .menuIndicator(.hidden)
    }
}

private struct CompactActionsMenu: View {
    let actions: [ToolbarActionView]
    let send: (Intent) -> Void

    var body: some View {
        if !actions.isEmpty { MoreMenu(entries: actions, send: send) }
    }
}

/// A button that shows the current choice (a task's status, in its tone) and opens a menu of the
/// others.
private struct ChoiceMenu: View {
    let menu: ToolbarMenuView
    let send: (Intent) -> Void

    var body: some View {
        Menu {
            ActionEntries(entries: menu.entries, send: send)
        } label: {
            OTHStack(spacing: .xs) {
                Circle().fill(menu.tone.color).frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                Text(menu.label)
            }
            .otPadding(.horizontal, .md)
        }
        .disabled(menu.disabledReason != nil)
        .help(menu.disabledReason ?? "")
        .accessibilityHint(menu.disabledReason ?? "")
    }
}

/// The primary action. With alternatives it is a split button: a `Menu` whose primary action runs
/// the main one and whose chevron lists the rest. A disabled main action keeps the menu usable,
/// as in the Dioxus toolbar, so it only withholds the click.
private struct PrimaryActionControl: View {
    let primary: PrimaryActionView
    let send: (Intent) -> Void
    var escapeStops = true

    private var action: ToolbarActionView { primary.action }

    var body: some View {
        if primary.menu.isEmpty {
            Button { send(action.intent) } label: {
                ToolbarActionLabel(action: action).otPadding(.horizontal, .md)
            }
                .buttonStyle(.borderedProminent)
                .tint(OTTheme.toneActive)
                // Esc stops a running turn (the thread's Stop is this button).
                .keyboardShortcut(action.intent == .stopChat && escapeStops ? .cancelAction : nil)
                .disabled(!action.isEnabled)
                .help(action.disabledReason ?? "")
                .accessibilityHint(action.disabledReason ?? "")
        } else {
            Menu {
                ActionEntries(entries: primary.menu, send: send)
            } label: {
                Text(action.label).otPadding(.horizontal, .md)
            } primaryAction: {
                if action.isEnabled { send(action.intent) }
            }
            #if os(macOS)
            .menuStyle(.borderedButton)
            #endif
            .tint(OTTheme.toneActive)
            .help(action.disabledReason ?? "")
            .accessibilityHint(action.disabledReason ?? "")
        }
    }
}

extension RouteToolbarView {
    /// A phone leaves out what acts on the Mac's disk: a skill's Reveal in Finder and Open in editor.
    func forThisDevice() -> RouteToolbarView {
        #if os(iOS)
        let onDisk: [Intent] = [
            .repositorySkills(input: .revealInFinder), .repositorySkills(input: .openInEditor),
        ]
        var copy = self
        copy.secondary.removeAll { onDisk.contains($0.intent) }
        copy.more.removeAll { onDisk.contains($0.intent) }
        return copy
        #else
        return self
        #endif
    }
}
