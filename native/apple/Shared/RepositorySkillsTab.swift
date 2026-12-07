// A repository's skills (boards 4 and 4b): the summary card on Agent setup that leads to them, the
// Skills tab (filter, grouped rows with Inherit / Shown / Hidden each) and the tab's right rail.
// Every word, count, tone and disabled reason comes from `RepositorySkillsView` and
// `SkillsCardView`; nothing here decides anything. The Dioxus app draws the same views
// (`crates/ui/src/skills_tab.rs`).
//
// A phone shows the choice read-only, like the MCP servers (ADR-16), and has no key strip or keys.

import SwiftUI

/// Whether this build can change what a repository loads: the Mac can, a phone cannot.
let skillsReadOnly: Bool = {
    #if os(iOS)
    true
    #else
    false
    #endif
}()

/// The intent a choice sends: the same one the hide-by-name box writes (`choice_intent` in app-core).
func skillChoiceIntent(name: String, repositoryId: String, hidden: Bool?) -> Intent {
    .mcp(input: .skills(.setRepository(name: name, repositoryId: repositoryId, hidden: hidden)))
}

/// The segmented Inherit / Shown / Hidden control of a skill; each option carries what to send.
/// Read-only (the chosen label as text) on a phone.
struct SkillChoiceControl: View {
    let name: String
    let repositoryId: String
    let options: [SkillChoiceView]
    let canChange: Bool
    let send: (Intent) -> Void

    var body: some View {
        if !options.isEmpty {
            if skillsReadOnly {
                Text(options.first(where: \.selected)?.label ?? "")
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                Picker(
                    name,
                    selection: Binding(
                        get: { options.firstIndex(where: \.selected) ?? 0 },
                        set: { index in
                            if options.indices.contains(index) {
                                send(skillChoiceIntent(
                                    name: name, repositoryId: repositoryId, hidden: options[index].hidden
                                ))
                            }
                        }
                    )
                ) {
                    ForEach(Array(options.enumerated()), id: \.offset) { index, option in
                        Text(option.label).tag(index)
                    }
                }
                .labelsHidden()
                .pickerStyle(.segmented)
                .fixedSize()
                .disabled(!canChange)
            }
        }
    }
}

/// The dot before a skill: on (loads), off (hidden) or missing (not on disk).
struct SkillDot: View {
    let found: Bool
    let loaded: Bool

    var body: some View {
        Circle()
            .fill(found ? (loaded ? Tokens.Colors.toneSuccess : Tokens.Colors.textMuted) : Color.clear)
            .overlay(Circle().stroke(found ? Color.clear : Tokens.Colors.toneWarning))
            .frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
            .accessibilityHidden(true)
    }
}

// MARK: - Agent setup card

/// The card on Agent setup: how many skills load here, where they come from and what is hidden,
/// with the button to the Skills tab.
struct SkillsCardBlock: View {
    let view: SkillsCardView
    let send: (Intent) -> Void

    private func line<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            content()
                .otPadding(.horizontal, .lg)
                .otPadding(.vertical, .md)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    var body: some View {
        PageCard(title: view.title, count: view.headline) {
            if view.detail != nil || view.hiddenDetail != nil || view.message != nil {
                line {
                    OTVStack(alignment: .leading, spacing: .xs) {
                        if let detail = view.detail {
                            Text(detail).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        if let hidden = view.hiddenDetail {
                            Text(hidden).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                        }
                        if let message = view.message {
                            Text(message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                    }
                }
            }
            line {
                RailLink(title: view.actionLabel) {
                    send(.repositoryDetail(input: .setTab(tab: .skills)))
                }
            }
        }
    }
}

// MARK: - Skills tab

/// The Skills tab: the filter bar and the groups of rows. On the Mac J and K move along the rows,
/// Enter opens one, H hides or shows it here and I goes back to inherit.
struct SkillsTab: View {
    let view: RepositorySkillsView
    let send: (Intent) -> Void

    @State private var query = ""
    @State private var focusedRow: String?
    @FocusState private var filterFocused: Bool
    @FocusState private var listFocused: Bool

    private func input(_ input: RepositorySkillsInput) { send(.repositorySkills(input: input)) }

    private var rows: [SkillRowView] { view.groups.flatMap(\.rows) }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            bar
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let message = view.emptyMessage {
                Text(message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            ForEach(view.groups, id: \.label) { group in
                SkillGroup(
                    group: group, focusedRow: focusedRow, send: send,
                    open: { input(.open(path: $0)) }
                )
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        #if os(macOS)
        .focusable()
        .focused($listFocused)
        .focusEffectDisabled()
        .onAppear { listFocused = true }
        .onChange(of: filterFocused) { _, focused in if !focused { listFocused = true } }
        .onKeyPress(phases: [.down, .repeat]) { press in handle(press) }
        #endif
        .onChange(of: view.filter) { _, new in if !filterFocused { query = new } }
        .onChange(of: query) { _, new in if new != view.filter { input(.setFilter(text: new)) } }
        .task { query = view.filter }
    }

    private var bar: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            FilterField(
                placeholder: view.filterPlaceholder, label: view.filterPlaceholder,
                text: $query, focused: $filterFocused
            )
            OTHStack(spacing: .sm) {
                ToolbarToggle(title: view.hiddenOnlyLabel, isOn: view.hiddenOnly, help: view.hiddenOnlyLabel) {
                    input(.setHiddenOnly(hiddenOnly: !view.hiddenOnly))
                }
                Button(view.rescanLabel) { input(.rescan) }
                    .buttonStyle(.bordered)
                    .disabled(!view.canRescan)
                if view.loading { ProgressView().controlSize(.small) }
                OTSpacer(minLength: .sm)
                Text(view.summary.headline).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(1)
            }
        }
    }

    // MARK: Keys

    private func handle(_ press: KeyPress) -> KeyPress.Result {
        guard !filterFocused, press.modifiers.isEmpty else { return .ignored }
        let repeating = press.phase == .repeat
        let focused = rows.first { $0.key == focusedRow }
        if press.key == .return {
            guard !repeating, let focused, focused.found else { return .ignored }
            input(.open(path: focused.key))
            return .handled
        }
        switch press.characters {
        case "j": moveFocus(1)
        case "k": moveFocus(-1)
        case "h":
            guard !repeating else { return .handled }
            if let focused, focused.canChange {
                send(skillChoiceIntent(name: focused.name, repositoryId: focused.repositoryId, hidden: focused.loaded))
            }
        case "i":
            guard !repeating else { return .handled }
            if let focused, focused.canChange {
                send(skillChoiceIntent(name: focused.name, repositoryId: focused.repositoryId, hidden: nil))
            }
        case "/":
            guard !repeating else { return .handled }
            filterFocused = true
        default: return .ignored
        }
        return .handled
    }

    private func moveFocus(_ delta: Int) {
        let keys = rows.map(\.key)
        guard !keys.isEmpty else { return }
        guard let current = focusedRow.flatMap({ keys.firstIndex(of: $0) }) else {
            focusedRow = delta > 0 ? keys.first : keys.last
            return
        }
        focusedRow = keys[max(0, min(keys.count - 1, current + delta))]
    }
}

private struct SkillGroup: View {
    let group: SkillGroupView
    let focusedRow: String?
    let send: (Intent) -> Void
    let open: (String) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            OTHStack(spacing: .sm) {
                Text(group.label).otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                    .accessibilityAddTraits(.isHeader)
                Text(String(group.count)).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                if !group.pathHint.isEmpty {
                    Text(group.pathHint).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1).truncationMode(.tail)
                }
                OTSpacer(minLength: .sm)
            }
            .otPadding(.horizontal, .sm)
            .otPadding(.vertical, .xs)
            ForEach(group.rows, id: \.key) { row in
                SkillRow(row: row, focused: focusedRow == row.key, send: send) { open(row.key) }
            }
        }
    }
}

private struct SkillRow: View {
    let row: SkillRowView
    let focused: Bool
    let send: (Intent) -> Void
    let open: () -> Void
    @State private var hovering = false

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                SkillDot(found: row.found, loaded: row.loaded)
                Text(row.name).otFont(.mono, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                    .lineLimit(1)
            }
            if let description = row.description {
                Text(description).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(2)
            }
            if let note = row.note {
                Text(note).otFont(.caption).foregroundStyle(row.noteTone.color)
            }
            if !row.canChange, let reason = row.disabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            SkillChoiceControl(
                name: row.name, repositoryId: row.repositoryId, options: row.options,
                canChange: row.canChange, send: send
            )
        }
        .otPadding(.horizontal, .sm)
        .otPadding(.vertical, .sm)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            focused || hovering ? Tokens.Colors.surfaceRaised : .clear,
            in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
        )
        .contentShape(Rectangle())
        .onTapGesture { if row.found { open() } }
        .onHover { hovering = $0 }
        .help(row.stateLabel)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(row.name)
        .accessibilityValue(row.stateLabel)
        .accessibilityAddTraits(row.found ? .isButton : [])
        .accessibilityAction(named: row.name) { if row.found { open() } }
    }
}

// MARK: - Rail

/// The Skills tab's right rail: what loads here, where skills come from, when they were read, and
/// the way to the settings.
struct SkillsRail: View {
    let view: RepositorySkillsView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xl) {
            PropertyRows(title: view.summary.headline, rows: view.summary.rows, send: send)
            OTVStack(alignment: .leading, spacing: .sm) {
                RailHead(title: view.sourcesHeading) { EmptyView() }
                ForEach(Array(view.sources.enumerated()), id: \.offset) { _, source in
                    RailCard {
                        OTVStack(alignment: .leading, spacing: .xxs) {
                            Text(source.path).otFont(.mono).foregroundStyle(Tokens.Colors.text)
                            Text(source.detail).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                    }
                }
                if let note = view.scannedNote {
                    Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            ReasonButton(
                title: view.settingsAction.label, enabled: view.settingsAction.isEnabled,
                reason: view.settingsAction.disabledReason
            ) { send(view.settingsAction.intent) }
        }
    }
}
