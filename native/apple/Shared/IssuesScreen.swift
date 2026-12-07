// The Issues tab (OT plan 01a2344c): one repository's issues from the tracker it is bound to, with
// an issue's detail, its comments and the tracker's transitions, and a "New issue" sheet. It decides
// nothing: every label, enabled state and reason comes from `IssuesView`, and each control sends an
// `IssuesInput`. An open issue replaces the list with its three-pane detail (the shell's Back, or
// Esc, closes it).

import SwiftUI

struct IssuesScreen: View {
    let view: IssuesView
    let send: (Intent) -> Void
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif
    private let scale = OTScale()

    private func input(_ input: IssuesInput) { send(.issues(input: input)) }

    private var wide: Bool {
        #if os(macOS)
        true
        #else
        sizeClass == .regular
        #endif
    }

    var body: some View {
        content
            .sheet(isPresented: Binding(
                get: { view.newIssue != nil },
                set: { if !$0 && view.newIssue != nil { input(.cancelNewIssue) } }
            )) {
                if let sheet = view.newIssue {
                    NewIssueSheet(view: sheet, picker: view.picker, send: input)
                        #if os(macOS)
                        .frame(width: scale(480))
                        #endif
                }
            }
    }

    @ViewBuilder private var content: some View {
        if let detail = view.detail {
            IssueDetailScreen(view: view, detail: detail, send: send)
        } else {
            IssueListColumn(view: view, send: send)
        }
    }
}

// MARK: - List

/// The issues list drawn to mockup 1: the header row, underline tabs with the filter buttons, rows
/// under their group headers, and (macOS) the key strip. Groups, counts, linked work and focus all
/// come from `IssuesView`; the keys send the same `IssuesInput`s the Dioxus list does.
private struct IssueListColumn: View {
    let view: IssuesView
    let send: (Intent) -> Void

    @State private var query = ""
    @State private var width: CGFloat = 0
    @FocusState private var filterFocused: Bool
    @FocusState private var listFocused: Bool
    private let scale = OTScale()

    private func input(_ input: IssuesInput) { send(.issues(input: input)) }

    /// Too narrow for the linked-work column and the key strip: a phone, or the list beside a detail.
    private var compact: Bool {
        #if os(iOS)
        true
        #else
        width > 0 && width < scale(720)
        #endif
    }

    private var empty: Bool { view.groups.allSatisfy { $0.rows.isEmpty } }
    private var rowPicker: Bool {
        switch view.picker?.kind {
        case .rowStatus, .rowAssignees, .rowLabels, .rowPriority: true
        default: false
        }
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            header
            notices
            OTVStack(alignment: .leading, spacing: .xs) {
                tabs
                list
            }
            #if os(macOS)
            if !compact { IssueKeyStrip(hints: view.keyStrip, footer: view.footerLabel) }
            #endif
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(Tokens.Colors.surface)
        .background(
            GeometryReader { geometry in
                Color.clear.onAppear { width = geometry.size.width }
                    .onChange(of: geometry.size.width) { _, new in width = new }
            }
        )
        .focusable()
        .focused($listFocused)
        .focusEffectDisabled()
        .onAppear { listFocused = true }
        .onChange(of: filterFocused) { _, focused in
            if focused { return }
            commitQuery()
            listFocused = true
        }
        .onChange(of: view.picker == nil) { _, closed in if closed { listFocused = true } }
        .onChange(of: view.filterFocus) { _, _ in filterFocused = true }
        .onChange(of: view.query) { _, new in if !filterFocused { query = new } }
        .task { query = view.query }
        .onKeyPress(phases: [.down, .repeat]) { press in handle(press) }
    }

    // MARK: Keys

    /// J, K, Enter, C, `/`, S, A, L, P and T, one `IssuesInput` each. Nothing happens while a text
    /// field has the keyboard (Esc there is the field's own), a picker is open, or a sheet is up.
    private func handle(_ press: KeyPress) -> KeyPress.Result {
        guard !filterFocused, view.picker == nil, view.newIssue == nil, view.detail == nil,
              press.modifiers.isEmpty
        else { return .ignored }
        let repeating = press.phase == .repeat
        let sent: IssuesInput?
        switch press.key {
        case .return: sent = repeating ? nil : .openFocused
        default:
            switch press.characters {
            case "j": sent = .focusNext
            case "k": sent = .focusPrevious
            case "c": sent = repeating ? nil : .startNewIssue
            case "/": sent = repeating ? nil : .focusFilter
            case "s": sent = repeating ? nil : .openPicker(kind: .rowStatus)
            case "a": sent = repeating ? nil : .openPicker(kind: .rowAssignees)
            case "l": sent = repeating ? nil : .openPicker(kind: .rowLabels)
            case "p": sent = repeating ? nil : .openPicker(kind: .rowPriority)
            case "t": sent = repeating ? nil : .startThreadForFocused
            default: return .ignored
            }
        }
        if let sent { input(sent) }
        return .handled
    }

    // MARK: Header

    @ViewBuilder private var header: some View {
        if compact {
            compactHeader
        } else {
            wideHeader
        }
    }

    /// A phone or a narrow window: the repository with Refresh and New issue, the filter box
    /// below. Group and Sort move to the filter row (`compactFilters`).
    private var compactHeader: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            OTHStack(spacing: .md) {
                repository
                OTSpacer(minLength: .sm)
                if view.loading { ProgressView().controlSize(.small) }
                refreshButton
                Button { input(.startNewIssue) } label: { Image(systemName: "plus") }
                    .buttonStyle(.borderedProminent)
                    .tint(OTTheme.toneActive)
                    .disabled(!view.canCreate)
                    .accessibilityLabel(view.newIssueLabel)
                    .accessibilityHint(view.createDisabledReason ?? "")
            }
            filterBox
        }
        .otPadding(.horizontal, .lg)
        .otPadding(.vertical, .sm)
        .overlay(alignment: .bottom) { Rectangle().fill(Tokens.Colors.border).frame(height: 1) }
    }

    private var refreshButton: some View {
        Button { input(.refresh) } label: { Image(systemName: "arrow.clockwise") }
            .disabled(!view.canRefresh)
            .help(view.refreshLabel)
            .accessibilityLabel(view.refreshLabel)
    }

    private var groupMenu: some View {
        RadioMenu(
            label: view.groupLabel,
            options: view.groupChoices.map { .init(value: $0.group, label: $0.label, selected: $0.selected) },
            pick: { input(.setGroupBy(group: $0)) }
        )
    }

    private var sortMenu: some View {
        RadioMenu(
            label: view.sortLabel,
            options: view.sortChoices.map { .init(value: $0.sort, label: $0.label, selected: $0.selected) },
            pick: { input(.setSort(sort: $0)) }
        )
    }

    private var wideHeader: some View {
        // The filter box's ideal width is pinned, so the choice never follows the query: a header
        // that flipped as the query grew would rebuild the field mid-typing.
        ViewThatFits(in: .horizontal) {
            OTHStack(spacing: .md) {
                repository
                filterBox.frame(minWidth: scale(150), idealWidth: scale(300), maxWidth: scale(420))
                OTSpacer(minLength: .sm)
                actions
            }
            OTVStack(alignment: .leading, spacing: .sm) {
                OTHStack(spacing: .md) {
                    repository
                    OTSpacer(minLength: .sm)
                    actions
                }
                filterBox
            }
        }
        .otPadding(.horizontal, .lg)
        .otPadding(.vertical, .sm)
        .overlay(alignment: .bottom) { Rectangle().fill(Tokens.Colors.border).frame(height: 1) }
    }

    @ViewBuilder private var repository: some View {
        if view.canPickRepository {
            repositoryMenu
        } else {
            Text(view.repositoryName).otFont(.headline).lineLimit(1)
        }
    }

    private var filterBox: some View {
        FilterField(
            placeholder: view.queryPlaceholder, label: "Filter issues", text: $query,
            focused: $filterFocused, onEscape: commitQuery
        )
    }

    private func commitQuery() {
        guard query != view.query else { return }
        input(.queryCommitted(text: query))
    }

    private var actions: some View {
        OTHStack(spacing: .sm) {
            if !compact, let synced = view.syncedLabel {
                Text(synced).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
            }
            if view.loading { ProgressView().controlSize(.small) }
            refreshButton
            groupMenu
            sortMenu
            Button { input(.startNewIssue) } label: {
                OTHStack(spacing: .sm) {
                    Text(view.newIssueLabel)
                    #if os(macOS)
                    KeyCap(text: "C", onAccent: true)
                    #endif
                }
            }
            .buttonStyle(.borderedProminent)
            .tint(OTTheme.toneActive)
            .disabled(!view.canCreate)
            .help(view.canCreate ? "" : view.createDisabledReason ?? "")
            .accessibilityHint(view.createDisabledReason ?? "")
        }
        .fixedSize(horizontal: true, vertical: false)
    }

    private var repositoryMenu: some View {
        Menu {
            ForEach(Array(view.repositoryGroups.enumerated()), id: \.offset) { _, group in
                if let heading = group.heading {
                    Section(heading) { options(of: group) }
                } else {
                    Section { options(of: group) }
                }
            }
        } label: {
            Text(view.repositoryName).otFont(.body, weight: .medium)
        }
        .menuStyle(.button)
        .fixedSize()
        .accessibilityLabel(view.repositoryLabel)
        .accessibilityValue(view.repositoryName)
    }

    private func options(of group: WorktreeScopeGroupView) -> some View {
        ForEach(group.options, id: \.key) { option in
            if let id = option.repositoryId {
                Button { input(.selectRepository(repositoryId: id)) } label: {
                    if option.selected {
                        Label(option.label, systemImage: "checkmark")
                    } else {
                        Text(option.label)
                    }
                }
            }
        }
    }

    // MARK: Notices

    @ViewBuilder private var notices: some View {
        if let unavailable = view.unavailable {
            OTHStack(spacing: .sm) {
                Banner(text: unavailable.message, tone: .warning)
                Button(unavailable.actionLabel) { input(unavailable.action) }
                    .buttonStyle(.bordered)
            }
            .otPadding(.horizontal, .lg)
        }
        if let error = view.error {
            Banner(text: error, tone: .danger).otPadding(.horizontal, .lg)
        }
    }

    // MARK: Tabs

    private func pickTab(_ index: Int) {
        let order: [IssueTab] = [.open, .assigned, .closed, .all]
        if order.indices.contains(index) { input(.setTab(tab: order[index])) }
    }

    @ViewBuilder private var tabs: some View {
        if compact {
            // A phone: the tabs, then Group, Sort and the filter buttons, each row scrolling
            // sideways rather than widening the screen.
            OTVStack(alignment: .leading, spacing: .xs) {
                ScrollView(.horizontal, showsIndicators: false) {
                    UnderlineTabs(label: view.title, tabs: view.tabs, pick: pickTab, trailing: { EmptyView() })
                        .otPadding(.horizontal, .lg)
                }
                ScrollView(.horizontal, showsIndicators: false) {
                    OTHStack(spacing: .sm) {
                        groupMenu
                        sortMenu
                        filterButtons
                    }
                    .otPadding(.horizontal, .lg)
                }
            }
        } else {
            UnderlineTabs(
                label: view.title, tabs: view.tabs, pick: pickTab,
                trailing: {
                    OTHStack(spacing: .sm) { filterButtons }
                        .otPadding(.bottom, .xxs)
                }
            )
            .otPadding(.horizontal, .lg)
        }
    }

    @ViewBuilder private var filterButtons: some View {
        ForEach(Array(view.filters.enumerated()), id: \.offset) { _, filter in
            IssueFilterButton(filter: filter, picker: view.picker, send: input)
        }
        if view.canClearFilters {
            Button(view.clearFiltersLabel) { input(.clearFilters) }
                .buttonStyle(.plain)
                .foregroundStyle(Tokens.Colors.textMuted)
                .otFont(.body)
        }
    }

    // MARK: Rows

    @ViewBuilder private var list: some View {
        if empty {
            if let message = view.emptyMessage, !view.loading {
                EmptyState(icon: "exclamationmark.circle", text: message)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ProgressView().frame(maxWidth: .infinity).otPadding(.xl)
                Spacer(minLength: 0)
            }
        } else {
            ScrollViewReader { proxy in
                ScrollView {
                    OTLazyVStack(alignment: .leading, spacing: .xxs) {
                        ForEach(view.groups, id: \.label) { group in
                            IssueGroupSection(
                                group: group, picker: view.picker, rowPicker: rowPicker,
                                compact: compact, send: input
                            )
                        }
                    }
                    .opacity(view.stale ? 0.7 : 1)
                }
                .onChange(of: view.groups.flatMap(\.rows).first(where: \.focused)?.key) { _, key in
                    if let key { proxy.scrollTo(key) }
                }
            }
            .refreshable { input(.refresh) }
        }
    }
}

/// One group's header (its label in its tone, and its count) and its rows.
private struct IssueGroupSection: View {
    let group: IssueGroupView
    let picker: IssueChoicePickerView?
    let rowPicker: Bool
    let compact: Bool
    let send: (IssuesInput) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            if group.showHeader {
                OTHStack(spacing: .sm) {
                    Text(group.label).otFont(.caption, weight: .semibold)
                    Text("\(group.count)").otFont(.caption).monospacedDigit()
                }
                .foregroundStyle(group.tone.color)
                .otPadding(.horizontal, .lg)
                .otPadding(.top, .md)
                .otPadding(.bottom, .xs)
                .accessibilityElement(children: .combine)
                .accessibilityAddTraits(.isHeader)
            }
            OTLazyVStack(spacing: .xxs) {
                ForEach(group.rows, id: \.key) { row in
                    IssueRow(row: row, compact: compact, send: send)
                        .id(row.key)
                        .pickerPresentation(isPresented: Binding(
                            get: { row.focused && rowPicker },
                            set: { if !$0, rowPicker { send(.closePicker) } }
                        )) {
                            if let picker { IssueChoicePicker(picker: picker, send: send) }
                        }
                }
            }
        }
    }
}

/// One issue on one 44-point line: state icon, key, title with its first label, linked work,
/// assignee and when it last changed.
private struct IssueRow: View {
    let row: IssueRowView
    let compact: Bool
    let send: (IssuesInput) -> Void
    @State private var hovering = false
    private let scale = OTScale()

    private var whoLabel: String { row.assigneesLabel.map { "Assigned to \($0)" } ?? "Unassigned" }

    var body: some View {
        Button {
            send(.focusRow(key: row.key))
            send(.openIssue(key: row.key))
        } label: {
            OTHStack(spacing: .md) {
                StateIconView(icon: row.stateIcon, tone: row.stateTone)
                    .frame(width: scale(12), height: scale(12))
                Text(row.displayKey)
                    .otFont(.caption, design: .monospaced)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(1)
                    .frame(width: scale(62), alignment: .leading)
                OTHStack(spacing: .sm) {
                    Text(row.title).otFont(.body, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.text)
                        .lineLimit(1)
                    // Compact rows give the title the room; the labels show in the issue.
                    if !compact, let label = row.labels.first {
                        ColorChip(text: label.name, color: label.color, help: label.description)
                            .lineLimit(1)
                            .fixedSize()
                            .frame(maxWidth: scale(140), alignment: .leading)
                    }
                    OTSpacer(minLength: .xs)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if !compact {
                    Text(linkedWork)
                        .otFont(.body)
                        .foregroundStyle(row.linkedWork?.tone.color ?? Tokens.Colors.textMuted)
                        .lineLimit(1)
                        .frame(width: scale(150), alignment: .leading)
                }
                who
                Text(row.updatedShort ?? "")
                    .otFont(.caption)
                    .monospacedDigit()
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(1)
                    .frame(width: scale(compact ? 40 : 56), alignment: .trailing)
                    .help(row.updatedLabel ?? "")
            }
            .otPadding(.horizontal, .lg)
            .frame(height: scale(44))
            .background(background)
            .overlay(alignment: .bottom) { Rectangle().fill(Tokens.Colors.border).frame(height: 1) }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .help(row.stateLabel)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(row.selected ? .isSelected : [])
    }

    private var linkedWork: String {
        guard let work = row.linkedWork else { return "" }
        return [work.text, work.more].compactMap { $0 }.joined(separator: " ")
    }

    private var background: Color {
        if row.selected { return OTTheme.toneActive.opacity(Tokens.Opacity.selection) }
        return row.focused || hovering ? Tokens.Colors.surfaceRaised : .clear
    }

    @ViewBuilder private var who: some View {
        Group {
            if let user = row.assignees.first {
                PickerAvatar(url: user.avatarUrl, name: user.login, size: 20)
            } else {
                Circle().strokeBorder(Tokens.Colors.textMuted, style: StrokeStyle(lineWidth: 1, dash: [2, 2]))
            }
        }
        .frame(width: scale(20), height: scale(20))
        .accessibilityLabel(whoLabel)
        .help(whoLabel)
    }
}

/// A dashed filter button (solid once it holds a value). The assignee and label ones open the
/// model's searchable picker under them; "Has a thread" is a toggle.
private struct IssueFilterButton: View {
    let filter: IssueFilterButtonView
    let picker: IssueChoicePickerView?
    let send: (IssuesInput) -> Void

    private var kind: IssuePickerKind? {
        switch filter.kind {
        case .assignee: .filterAssignee
        case .label: .filterLabels
        case .priority: .filterPriority
        case .hasThread: nil
        }
    }

    var body: some View {
        Button { send(filter.input) } label: {
            OTHStack(spacing: .xs) {
                Text(filter.label)
                if let value = filter.value { Text(value).foregroundStyle(OTTheme.toneActive) }
            }
            .otFont(.body)
            .foregroundStyle(filter.active ? Tokens.Colors.text : Tokens.Colors.textMuted)
            .lineLimit(1)
            .otPadding(.horizontal, .md)
            .frame(height: OTScale()(28))
            .overlay(
                RoundedRectangle(cornerRadius: Tokens.Radius.sm)
                    .strokeBorder(
                        Tokens.Colors.border,
                        style: StrokeStyle(lineWidth: 1, dash: filter.active ? [] : [3, 3])
                    )
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(filter.disabledReason != nil)
        .help(filter.disabledReason ?? "")
        .accessibilityAddTraits(kind == nil && filter.active ? .isSelected : [])
        .pickerPresentation(isPresented: Binding(
            get: { kind != nil && picker?.kind == kind },
            set: { if !$0, kind != nil, picker?.kind == kind { send(.closePicker) } }
        )) {
            if let picker { IssueChoicePicker(picker: picker, send: send) }
        }
    }
}

/// The key strip under the list: each key as a cap with what it does, then how far the listing
/// went.
private struct IssueKeyStrip: View {
    let hints: [IssueKeyHintView]
    let footer: String?
    private let scale = OTScale()

    var body: some View {
        OTHStack(spacing: .lg) {
            ForEach(Array(hints.enumerated()), id: \.offset) { _, hint in
                OTHStack(spacing: .xs) {
                    KeyCap(text: hint.keys)
                    Text(hint.label)
                }
            }
            OTSpacer(minLength: .sm)
            if let footer { Text(footer) }
        }
        .otFont(.caption)
        .foregroundStyle(Tokens.Colors.textMuted)
        .lineLimit(1)
        .otPadding(.horizontal, .lg)
        .frame(minHeight: scale(34))
        .overlay(alignment: .top) { Rectangle().fill(Tokens.Colors.border).frame(height: 1) }
        .accessibilityElement(children: .combine)
    }
}

/// A key as a small bordered cap.
private struct KeyCap: View {
    let text: String
    var onAccent = false

    var body: some View {
        Text(text)
            .otFont(.caption, design: .monospaced)
            .foregroundStyle(onAccent ? Tokens.Colors.onAccent : Tokens.Colors.text)
            .otPadding(.horizontal, .xs)
            .overlay(
                RoundedRectangle(cornerRadius: Tokens.Radius.sm)
                    .stroke(onAccent ? Tokens.Colors.onAccent.opacity(0.6) : Tokens.Colors.border)
            )
            .accessibilityHidden(true)
    }
}

/// The state icon of a row in its state's tone: dashed for backlog, a ring for not started, a
/// half-filled ring for started, a ring with a dot for review, a check for done, a cross for
/// cancelled.
struct StateIconView: View {
    let icon: IssueStateIcon
    let tone: Tone

    var body: some View {
        Canvas { context, size in
            let unit = size.width / 12
            let color = tone.color
            let ring = Path(ellipseIn: CGRect(x: 1.5 * unit, y: 1.5 * unit, width: 9 * unit, height: 9 * unit))
            let disc = Path(ellipseIn: CGRect(x: 0.75 * unit, y: 0.75 * unit, width: 10.5 * unit, height: 10.5 * unit))
            let line = StrokeStyle(lineWidth: 1.5 * unit, lineCap: .round, lineJoin: .round)
            let onAccent = Tokens.Colors.onAccent
            switch icon {
            case .backlog:
                context.stroke(ring, with: .color(color), style: StrokeStyle(lineWidth: 1.5 * unit, dash: [2 * unit, 2 * unit]))
            case .unstarted:
                context.stroke(ring, with: .color(color), style: line)
            case .started:
                context.stroke(ring, with: .color(color), style: line)
                var half = Path()
                half.move(to: CGPoint(x: 6 * unit, y: 3 * unit))
                half.addArc(center: CGPoint(x: 6 * unit, y: 6 * unit), radius: 3 * unit,
                            startAngle: .degrees(-90), endAngle: .degrees(90), clockwise: false)
                half.closeSubpath()
                context.fill(half, with: .color(color))
            case .review:
                context.stroke(ring, with: .color(color), style: line)
                context.fill(Path(ellipseIn: CGRect(x: 4 * unit, y: 4 * unit, width: 4 * unit, height: 4 * unit)), with: .color(color))
            case .done:
                context.fill(disc, with: .color(color))
                var tick = Path()
                tick.move(to: CGPoint(x: 3.7 * unit, y: 6.1 * unit))
                tick.addLine(to: CGPoint(x: 5.4 * unit, y: 7.8 * unit))
                tick.addLine(to: CGPoint(x: 8.4 * unit, y: 4.6 * unit))
                context.stroke(tick, with: .color(onAccent), style: line)
            case .cancelled:
                context.fill(disc, with: .color(color))
                var cross = Path()
                cross.move(to: CGPoint(x: 4 * unit, y: 4 * unit))
                cross.addLine(to: CGPoint(x: 8 * unit, y: 8 * unit))
                cross.move(to: CGPoint(x: 8 * unit, y: 4 * unit))
                cross.addLine(to: CGPoint(x: 4 * unit, y: 8 * unit))
                context.stroke(cross, with: .color(onAccent), style: line)
            }
        }
        .accessibilityHidden(true)
    }
}

/// Labels as small neutral pills that wrap.
private struct LabelChips: View {
    let labels: [IssueLabelView]
    private let scale = OTScale()

    var body: some View {
        WrapLayout(spacing: scale(.xs)) {
            ForEach(labels, id: \.name) { ColorChip(text: $0.name, color: $0.color, help: $0.description) }
        }
    }
}

// MARK: - Fields

/// A text field whose every change goes to the model (a draft). It follows the model's value when
/// that changes under it (a cleared composer), but never while the user is typing in it.
private struct DraftField: View {
    let label: String
    let placeholder: String
    let value: String
    var lines: ClosedRange<Int> = 1...1
    /// A counter the model bumps to ask for focus (quote reply); 0 never does.
    var focusToken: UInt64 = 0
    /// Told when the field gains or loses focus.
    var onFocusChange: (Bool) -> Void = { _ in }
    /// Sees Return before the field does; `.handled` stops it adding a line.
    var onReturn: ((KeyPress) -> KeyPress.Result)?
    /// Esc leaves the field.
    var blursOnEscape = false
    let onChange: (String) -> Void

    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        TextField(label, text: $draft, prompt: Text(placeholder), axis: .vertical)
            .labelsHidden()
            .lineLimit(lines)
            .focused($focused)
            .otField(focused: focused)
            .otFont(.body)
            .onChange(of: focused) { _, now in onFocusChange(now) }
            .onKeyPress(keys: [.return], phases: .down) { press in onReturn?(press) ?? .ignored }
            .onKeyPress(.escape) {
                guard blursOnEscape else { return .ignored }
                focused = false
                return .handled
            }
            .onAppear { draft = value }
            .onChange(of: focusToken) { _, new in
                if new != 0 {
                    draft = value
                    focused = true
                }
            }
            .onChange(of: draft) { _, new in
                if new != value { onChange(new) }
            }
            .onChange(of: value) { _, new in
                if !focused || new.isEmpty { draft = new }
            }
    }
}

// MARK: - Detail

/// What the open issue's screen and the toolbar's Status menu share: whether the dock's field has
/// the keyboard (the screen's keys then stand down) and whether the Status menu is open.
@MainActor
final class IssueDetailKeys: ObservableObject {
    @Published var dockFocused = false
    @Published var statusOpen = false
}

/// An open issue (mockup 2): the listing's rail, the issue with its Activity panel and the message
/// dock, and the properties, work and keys. The title-bar toolbar (breadcrumb, stepper, Copy link,
/// Open in tracker, Status menu, Start a thread) is `IssuesView.toolbar`, drawn by the shell. On a
/// narrow window the rail and the properties are sheets opened from a bar over the issue.
private struct IssueDetailScreen: View {
    let view: IssuesView
    let detail: IssueDetailView
    let send: (Intent) -> Void

    @EnvironmentObject private var keys: IssueDetailKeys
    @Environment(\.otCommanderOpen) private var commanderOpen
    @State private var railOpen = false
    @State private var propsOpen = false
    private let scale = OTScale()

    private func input(_ input: IssuesInput) { send(.issues(input: input)) }

    var body: some View {
        GeometryReader { geometry in
            // Room for the rail, a readable column and the properties side by side.
            let wide = geometry.size.width >= scale(700)
            let railWidth = min(max(geometry.size.width * 0.22, scale(200)), scale(280))
            TaskRailLayout(
                view: detail.rail, title: detail.railTitle, wide: wide,
                open: $railOpen, onSelect: { input(.openIssue(key: $0)) }, railWidth: railWidth,
                head: { railHead },
                main: { column(wide: wide) }
            )
            .detailInspector(wide: wide, open: $propsOpen, title: detail.propertiesHeading) {
                inspector
            }
        }
        .background(Tokens.Colors.surface)
        .background { shortcuts }
        // Another issue (stepped to, or picked in the rail) closes the sheets.
        .onChange(of: detail.key) { _, _ in
            railOpen = false
            propsOpen = false
        }
        .issueDeleteDialog(detail.pendingDelete, send: input)
        .sheet(isPresented: Binding(
            get: { detail.duplicatePrompt != nil },
            set: { if !$0 && detail.duplicatePrompt != nil { input(.cancelDuplicate) } }
        )) {
            if let prompt = detail.duplicatePrompt {
                DuplicateSheet(prompt: prompt, send: input)
                    #if os(macOS)
                    .frame(width: 420)
                    #endif
            }
        }
    }

    // MARK: Keys

    /// J / K step, Esc goes back to the list, R comments, T starts a thread, S opens the Status
    /// menu and A, L and P open the pickers: the keys the Dioxus screen listens for. Hidden buttons,
    /// so they work without focusing the screen. They stand down while a text field, a menu, a
    /// dialog or a picker has the keyboard.
    private var shortcuts: some View {
        ZStack {
            if detail.position?.prevId != nil {
                Button("Previous issue") { input(.stepIssue(direction: .previous)) }
                    .keyboardShortcut("k", modifiers: [])
            }
            if detail.position?.nextId != nil {
                Button("Next issue") { input(.stepIssue(direction: .next)) }
                    .keyboardShortcut("j", modifiers: [])
            }
            Button("Back to the list") { input(.closeDetail) }
                .keyboardShortcut(.escape, modifiers: [])
            Button("Comment") { input(.setDockMode(mode: .comment)) }
                .keyboardShortcut("r", modifiers: [])
            Button("Start a thread") { input(.startThread) }
                .keyboardShortcut("t", modifiers: [])
            Button("Status menu") { if detail.statusMenu.canOpen { keys.statusOpen = true } }
                .keyboardShortcut("s", modifiers: [])
            Button("Assignees") { input(.openPicker(kind: .assignees)) }
                .keyboardShortcut("a", modifiers: [])
            Button("Labels") { input(.openPicker(kind: .labels)) }
                .keyboardShortcut("l", modifiers: [])
            Button("Priority") { input(.openPicker(kind: .priority)) }
                .keyboardShortcut("p", modifiers: [])
        }
        .disabled(
            commanderOpen || keys.dockFocused || keys.statusOpen || view.picker != nil
                || detail.editing != nil || detail.pendingDelete != nil || detail.duplicatePrompt != nil
                || detail.comments.contains { $0.editing != nil || $0.pendingDelete != nil }
        )
        .opacity(0)
        .frame(width: 0, height: 0)
        .accessibilityHidden(true)
    }

    // MARK: Rail

    private var railHead: some View {
        OTHStack(spacing: .sm) {
            Text(detail.railTitle).otFont(.caption, weight: .semibold)
            OTSpacer(minLength: .sm)
            Text(detail.railNote).otFont(.caption)
        }
        .foregroundStyle(Tokens.Colors.textMuted)
        .otPadding(.sm)
        .accessibilityElement(children: .combine)
    }

    // MARK: Main column

    private func column(wide: Bool) -> some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) {
                if !wide {
                    OTHStack(spacing: .sm) {
                        Button(detail.railTitle) { railOpen = true }.buttonStyle(.bordered)
                        Button(detail.propertiesHeading) { propsOpen = true }.buttonStyle(.bordered)
                    }
                }
                header
                if let error = detail.error { Banner(text: error, tone: .danger) }
                bodyBlock
                ActivityPanel(detail: detail, send: input, intent: send)
            }
            .otPadding(.lg)
            .otMaxWidth(.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
            .panToScroll()
        }
        .id(detail.key)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            IssueDock(dock: detail.dock, keyLabel: detail.displayKey, send: input)
        }
    }

    private var header: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(alignment: .top, spacing: .sm) {
                Text(detail.title)
                    .otFont(.title)
                    .foregroundStyle(Tokens.Colors.text)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if detail.loading { ProgressView().controlSize(.small) }
                if hasMenu(detail.menu) {
                    IssueItemMenu(menu: detail.menu, commentId: nil, send: input, intent: send)
                }
            }
            if let byline = detail.byline {
                Text(byline).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }

    @ViewBuilder private var bodyBlock: some View {
        if let edit = detail.editing {
            IssueEditor(edit: edit, send: input)
        } else if detail.body != nil || detail.bodyEmptyMessage != nil {
            Group {
                if let doc = detail.body {
                    MarkdownView(doc: doc).frame(maxWidth: .infinity, alignment: .leading)
                } else if let message = detail.bodyEmptyMessage {
                    Text(message).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            .issueContextMenu(detail.menu, commentId: nil, send: input, intent: send)
        }
    }

    // MARK: Inspector

    /// The property rows, the work linked in OpenThrottle and the keys, as the view gives them.
    @ViewBuilder private var inspector: some View {
        OTVStack(alignment: .leading, spacing: .lg) {
            PropertyRows(title: detail.propertiesHeading, rows: detail.properties, send: send)
                .pickerPresentation(isPresented: Binding(
                    get: { propertyPickerOpen },
                    set: { if !$0 && propertyPickerOpen { input(.closePicker) } }
                )) {
                    if let picker = view.picker { IssueChoicePicker(picker: picker, send: input) }
                }
            if let yourself = detail.assignYourself {
                Button(yourself.label) { input(.assignYourself) }
                    .otLinkButton()
                    .otFont(.caption)
                    .disabled(!yourself.enabled)
                    .help(yourself.disabledReason ?? "")
            }
            IssueWork(detail: detail, send: input, intent: send)
            #if os(macOS)
            // A phone has no keyboard shortcuts to list.
            PropertyRows(title: detail.keysHeading, rows: detail.keys, send: send)
            #endif
        }
    }

    /// Whether a picker the property rows open is showing (the row pickers belong to the list).
    private var propertyPickerOpen: Bool {
        switch view.picker?.kind {
        case .assignees, .labels, .issueType, .milestone, .priority: true
        default: false
        }
    }
}

// MARK: Status menu

/// The Status button in the title bar and its menu: the tracker's own states or moves, the current
/// one marked. Every row, hint and reason is the view's.
struct IssueStatusMenu: View {
    let menu: IssueStatusMenuView
    let send: (IssuesInput) -> Void
    @ObservedObject var keys: IssueDetailKeys

    var body: some View {
        Button { keys.statusOpen.toggle() } label: {
            OTHStack(spacing: .xs) {
                StateIconView(icon: menu.icon, tone: menu.tone)
                    .frame(width: Tokens.Layout.dot * 1.2, height: Tokens.Layout.dot * 1.2)
                Text(menu.label)
                Image(systemName: "chevron.down").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            .otPadding(.horizontal, .md)
        }
        .disabled(!menu.canOpen)
        .help(menu.disabledReason ?? menu.title)
        .accessibilityHint(menu.disabledReason ?? "")
        .accessibilityLabel("\(menu.title): \(menu.label)")
        .pickerPresentation(isPresented: $keys.statusOpen) {
            IssueStatusList(menu: menu, send: send) { keys.statusOpen = false }
        }
    }
}

private struct IssueStatusList: View {
    let menu: IssueStatusMenuView
    let send: (IssuesInput) -> Void
    let close: () -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            OTHStack(spacing: .sm) {
                Text(menu.title).otFont(.caption, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.textMuted)
                OTSpacer(minLength: .sm)
                #if os(macOS)
                Keycap(text: menu.key)
                #endif
            }
            .otPadding(.horizontal, .sm)
            .otPadding(.vertical, .xs)
            if menu.loading && menu.rows.isEmpty {
                Text("Loading…").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .otPadding(.sm)
            }
            ForEach(Array(menu.rows.enumerated()), id: \.offset) { _, row in
                StatusRow(row: row) {
                    close()
                    if let choice = row.input { send(choice) }
                }
            }
        }
        .otPadding(.sm)
        #if os(macOS)
        .frame(width: 300)
        #else
        // A sheet on the phone: the list starts at the top, not in the middle of the detent.
        .otPadding(.top, .lg)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        #endif
        .accessibilityElement(children: .contain)
        .accessibilityLabel(menu.title)
    }
}

private struct StatusRow: View {
    let row: IssueStatusRowView
    let choose: () -> Void

    var body: some View {
        Button(action: choose) {
            OTHStack(spacing: .sm) {
                StateIconView(icon: row.icon, tone: row.tone)
                    .frame(width: Tokens.Layout.dot * 1.2, height: Tokens.Layout.dot * 1.2)
                Text(row.label).otFont(.body).foregroundStyle(Tokens.Colors.text)
                OTSpacer(minLength: .sm)
                if !row.hint.isEmpty {
                    Text(row.hint).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                if row.current { Image(systemName: "checkmark").otFont(.caption) }
            }
            .otPadding(.horizontal, .sm)
            .otPadding(.vertical, .xs)
            .background(
                row.current ? OTTheme.toneActive.opacity(Tokens.Opacity.selection) : .clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!row.current && !row.canChoose)
        .help(row.disabledReason ?? "")
        .accessibilityAddTraits(row.current ? .isSelected : [])
    }
}

// MARK: Activity

/// Activity / Comments / Threads: the shared underline tabs over the selected tab's rows.
private struct ActivityPanel: View {
    let detail: IssueDetailView
    let send: (IssuesInput) -> Void
    let intent: (Intent) -> Void

    private var activity: IssueActivityView { detail.activity }

    var body: some View {
        Card {
            OTVStack(alignment: .leading, spacing: .sm) {
                UnderlineTabs(label: "Issue activity", tabs: activity.tabs) { index in
                    if activity.kinds.indices.contains(index) {
                        send(.setActivityTab(tab: activity.kinds[index]))
                    }
                }
                .otPadding(.horizontal, .md)
                OTVStack(alignment: .leading, spacing: .xs) {
                    content
                }
                .otPadding(.horizontal, .md)
                .otPadding(.bottom, .md)
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(detail.commentsHeading)
    }

    @ViewBuilder private var content: some View {
        switch activity.selected {
        case .activity:
            if activity.rows.isEmpty { empty(activity.emptyMessage) }
            ForEach(Array(activity.rows.enumerated()), id: \.offset) { _, row in
                ActivityRow(row: row, intent: intent)
            }
        case .comments:
            if detail.comments.isEmpty { empty(activity.emptyMessage ?? detail.commentsEmptyMessage) }
            ForEach(detail.comments, id: \.id) { comment in
                IssueCommentCard(comment: comment, send: send, intent: intent)
            }
        case .threads:
            if detail.work.threads.isEmpty { empty(activity.emptyMessage) }
            ForEach(detail.work.threads, id: \.chatId) { thread in
                ThreadRow(thread: thread, intent: intent)
            }
        }
    }

    @ViewBuilder private func empty(_ message: String?) -> some View {
        if let message {
            Text(message).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
        }
    }
}

/// One line of the Activity tab: a dot (accent when it happened in OpenThrottle), the sentence and
/// when. A row that leads somewhere (a thread, a pull request) is a button.
private struct ActivityRow: View {
    let row: IssueActivityRowView
    let intent: (Intent) -> Void

    var body: some View {
        if let open = row.open {
            Button { intent(open) } label: { line }.buttonStyle(.plain)
        } else {
            line
        }
    }

    private var line: some View {
        OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
            Circle()
                .fill(row.fromOpenthrottle ? OTTheme.toneActive : Tokens.Colors.textMuted)
                .frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                .accessibilityHidden(true)
            Text(row.text)
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.text)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let when = row.when {
                Text(when).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .otPadding(.vertical, .xxs)
        .contentShape(Rectangle())
    }
}

/// One linked thread on the Threads tab, with its pull request under it.
private struct ThreadRow: View {
    let thread: IssueThreadView
    let intent: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            Button { intent(thread.open) } label: {
                OTHStack(spacing: .sm) {
                    Circle().fill(thread.tone.color).frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                    Text(thread.title).otFont(.body).foregroundStyle(Tokens.Colors.text)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Text(thread.stateLabel).otFont(.caption).foregroundStyle(thread.tone.color)
                    if let linked = thread.linkedLabel {
                        Text(linked).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            if let pr = thread.pullRequest { PullRequestRow(pr: pr, intent: intent) }
        }
    }
}

private struct PullRequestRow: View {
    let pr: IssuePullRequestView
    let intent: (Intent) -> Void

    var body: some View {
        Button { intent(pr.open) } label: {
            OTHStack(spacing: .sm) {
                Text(pr.label).otFont(.body).foregroundStyle(Tokens.Colors.text)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Text(pr.stateLabel).otFont(.caption).foregroundStyle(pr.tone.color)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(pr.url)
    }
}

// MARK: Work

/// "Work in OpenThrottle": threads, pull requests and the branch, with the link-to-chat menu.
private struct IssueWork: View {
    let detail: IssueDetailView
    let send: (IssuesInput) -> Void
    let intent: (Intent) -> Void

    private var work: IssueWorkView { detail.work }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Text(work.heading)
                .otFont(.caption, weight: .semibold)
                .foregroundStyle(Tokens.Colors.textMuted)
                .accessibilityAddTraits(.isHeader)
            if work.threads.isEmpty {
                emptyRow("Thread", work.threadsEmpty)
            }
            ForEach(work.threads, id: \.chatId) { thread in
                workRow(
                    title: thread.title, state: thread.stateLabel, tone: thread.tone, dot: true,
                    help: thread.title
                ) { intent(thread.open) }
            }
            if work.pullRequests.isEmpty {
                emptyRow("Pull request", work.pullRequestsEmpty)
            }
            ForEach(work.pullRequests, id: \.url) { pr in
                workRow(title: pr.label, state: pr.stateLabel, tone: pr.tone, dot: false, help: pr.url) {
                    intent(pr.open)
                }
            }
            if let branch = work.branch { branchRow(branch) }
            linkChat
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(work.heading)
    }

    private func emptyRow(_ label: String, _ empty: String) -> some View {
        OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
            Text(label).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            OTSpacer(minLength: .sm)
            Text(empty).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
        }
    }

    private func workRow(
        title: String, state: String, tone: Tone, dot: Bool, help: String, open: @escaping () -> Void
    ) -> some View {
        Button(action: open) {
            OTHStack(spacing: .sm) {
                if dot {
                    Circle().fill(tone.color).frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                }
                Text(title).otFont(.body).foregroundStyle(Tokens.Colors.text).lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Text(state).otFont(.body).foregroundStyle(tone.color).lineLimit(1)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(help)
    }

    private func branchRow(_ branch: IssueBranchView) -> some View {
        Button {
            intent(.copyText(text: branch.copy.text, label: branch.copy.toastLabel))
        } label: {
            OTHStack(spacing: .md) {
                Text(branch.name).otFont(.mono).foregroundStyle(Tokens.Colors.text).lineLimit(1)
                    .truncationMode(.middle)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Text(branch.copy.label).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            .otPadding(.horizontal, .sm)
            .otPadding(.vertical, .xs)
            .background(Tokens.Colors.surface, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(branch.suggested ? "A name made from the key and title" : "")
    }

    private var linkChat: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                Menu {
                    ForEach(detail.linkChatChoices, id: \.chatId) { choice in
                        Button(choice.title) { send(.linkToChat(chatId: choice.chatId)) }
                            .disabled(!detail.canLinkChat)
                    }
                    if !detail.linkChatChoices.isEmpty { Divider() }
                    Button(detail.linkNewChatLabel) { send(.linkToNewChat) }
                        .disabled(!detail.canLinkNewChat)
                } label: {
                    Text(detail.linkChatLabel)
                }
                .menuStyle(.button)
                .fixedSize()
                .disabled(detail.linkingChat || (!detail.canLinkChat && !detail.canLinkNewChat))
                .help(detail.linkChatDisabledReason ?? detail.linkNewChatDisabledReason ?? detail.linkChatLabel)
                if detail.linkingChat { ProgressView().controlSize(.small) }
            }
            if !detail.canLinkChat && !detail.canLinkNewChat {
                Reason(text: detail.linkChatDisabledReason ?? detail.linkNewChatDisabledReason)
            } else if !detail.canLinkChat, !detail.linkChatChoices.isEmpty {
                Reason(text: detail.linkChatDisabledReason)
            } else if !detail.canLinkNewChat {
                Reason(text: detail.linkNewChatDisabledReason)
            }
            if let status = detail.linkChatStatus {
                Text(status).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }
}

// MARK: Dock

/// The message box under the issue: the key chip, the box, the Comment / Ask the agent switch and
/// Send. Return sends; what sending does (a comment, a new thread, a message to the latest) and the
/// hint that says so are the view's.
private struct IssueDock: View {
    let dock: IssueDockView
    let keyLabel: String
    let send: (IssuesInput) -> Void
    @EnvironmentObject private var keys: IssueDetailKeys
    @State private var width: CGFloat = 0
    private let scale = OTScale()

    /// One line when the dock is wide enough, else the modes and Send drop below the field. The
    /// choice reads the dock's width, never the draft's: a layout that flipped as the draft grew
    /// would rebuild the field mid-typing and drop the keys that follow.
    private var oneLine: Bool { width == 0 || width >= scale(560) }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            if let hint = dock.hint {
                Text(hint).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            let layout = oneLine
                ? AnyLayout(HStackLayout(spacing: scale(.sm)))
                : AnyLayout(VStackLayout(alignment: .leading, spacing: scale(.sm)))
            layout {
                OTHStack(spacing: .sm) { chip; field }
                OTHStack(spacing: .sm) {
                    modes
                    if !oneLine { OTSpacer(minLength: .sm) }
                    sendButton
                }
                .fixedSize(horizontal: oneLine, vertical: false)
            }
        }
        .background(
            GeometryReader { geometry in
                Color.clear.onAppear { width = geometry.size.width }
                    .onChange(of: geometry.size.width) { _, new in width = new }
            }
        )
        .otPadding(.horizontal, .lg)
        .otPadding(.vertical, .sm)
        .background(Tokens.Colors.surface)
        .overlay(alignment: .top) { Rectangle().fill(Tokens.Colors.border).frame(height: 1) }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Message")
    }

    private var chip: some View {
        Text(keyLabel)
            .otFont(.caption, weight: .medium, design: .monospaced)
            .foregroundStyle(Tokens.Colors.text)
            .otPadding(.horizontal, .sm)
            .otPadding(.vertical, .xxs)
            .background(Tokens.Colors.surfaceRaised, in: Capsule())
            .overlay(Capsule().stroke(Tokens.Colors.border))
    }

    private var field: some View {
        DraftField(
            label: dock.placeholder, placeholder: dock.placeholder, value: dock.draft,
            lines: 1...6, focusToken: dock.focus,
            onFocusChange: { keys.dockFocused = $0 },
            onReturn: { press in
                // Shift+Return is a new line; Return sends when the view says it can.
                guard !press.modifiers.contains(.shift) else { return .ignored }
                if dock.canSend { send(.submitDock) }
                return .handled
            },
            blursOnEscape: true
        ) { send(.setDockDraft(text: $0)) }
    }

    private var modes: some View {
        OTHStack(spacing: .xxs) {
            ForEach(Array(dock.modes.enumerated()), id: \.offset) { _, mode in
                Button { send(.setDockMode(mode: mode.mode)) } label: {
                    Text(mode.label)
                        .otFont(.body)
                        .foregroundStyle(mode.selected ? Tokens.Colors.text : Tokens.Colors.textMuted)
                        .otPadding(.horizontal, .md)
                        .otPadding(.vertical, .xs)
                        .background(
                            mode.selected ? Tokens.Colors.surfaceRaised : .clear,
                            in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
                        )
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(mode.selected ? .isSelected : [])
            }
        }
        .otPadding(.xxs)
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border))
        .fixedSize()
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Message mode")
    }

    private var sendButton: some View {
        Button { send(.submitDock) } label: {
            Group {
                if dock.sending {
                    ProgressView().controlSize(.small)
                } else {
                    Image(systemName: "arrow.up")
                }
            }
            .otPadding(.horizontal, .xs)
        }
        .buttonStyle(.borderedProminent)
        .tint(OTTheme.toneActive)
        .disabled(!dock.canSend)
        .help(dock.canSend ? dock.sendLabel : dock.sendDisabledReason ?? dock.sendLabel)
        .accessibilityLabel(dock.sendLabel)
        .accessibilityHint(dock.sendDisabledReason ?? "")
    }
}

// MARK: - Comments, menus, editor

private func hasMenu(_ menu: IssueMenuView) -> Bool {
    !menu.copyActions.isEmpty || !menu.actions.isEmpty
}

/// One comment: author, time and the "…" menu; collapsed with its reason and a Show control when
/// hidden; an editor in place while it is being edited.
private struct IssueCommentCard: View {
    let comment: IssueCommentView
    let send: (IssuesInput) -> Void
    let intent: (Intent) -> Void

    var body: some View {
        if let edit = comment.editing {
            IssueEditor(edit: edit, send: send)
        } else {
            let collapsed = comment.hiddenReason != nil && !comment.expanded
            Card {
                OTVStack(alignment: .leading, spacing: .sm) {
                    OTHStack(spacing: .sm) {
                        Text(comment.author).otFont(.body, weight: .semibold)
                            .foregroundStyle(Tokens.Colors.text)
                        if let created = comment.createdLabel {
                            Text(created).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        OTSpacer(minLength: .sm)
                        if hasMenu(comment.menu) {
                            IssueItemMenu(menu: comment.menu, commentId: comment.id, send: send, intent: intent)
                        }
                    }
                    if let reason = comment.hiddenReason {
                        OTHStack(spacing: .sm) {
                            Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                            if let label = comment.expandLabel {
                                Button(label) { send(.toggleHiddenComment(commentId: comment.id)) }
                                    .otLinkButton()
                                    .otFont(.caption)
                            }
                        }
                    }
                    if !collapsed {
                        MarkdownView(doc: comment.body)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                .otPadding(.md)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .opacity(collapsed ? 0.7 : 1)
            .issueContextMenu(comment.menu, commentId: comment.id, send: send, intent: intent)
            .issueDeleteDialog(comment.pendingDelete, send: send)
        }
    }
}

/// The items of an issue's or comment's menu: the copy entries, then what can be done to it.
private struct IssueMenuItems: View {
    let menu: IssueMenuView
    let commentId: String?
    let send: (IssuesInput) -> Void
    let intent: (Intent) -> Void

    var body: some View {
        ForEach(menu.copyActions, id: \.label) { item in
            Button(item.label) { intent(.copyText(text: item.text, label: item.toastLabel)) }
        }
        if !menu.copyActions.isEmpty && !menu.actions.isEmpty { Divider() }
        ForEach(menu.actions, id: \.label) { action in
            if action.id == .hide {
                Menu(action.label) {
                    ForEach(action.hideReasons, id: \.label) { choice in
                        Button(choice.label) {
                            if let commentId { send(.hideComment(commentId: commentId, reason: choice.reason)) }
                        }
                    }
                }
                .disabled(!action.enabled)
            } else {
                Button(role: action.destructive ? .destructive : nil) { run(action.id) } label: {
                    Text(action.label)
                }
                .disabled(!action.enabled)
                .help(action.disabledReason ?? "")
            }
        }
    }

    private func run(_ action: IssueAction) {
        switch action {
        // The whole body is quoted: SwiftUI's Markdown view gives no selection to quote.
        case .quoteReply: send(.quoteReply(commentId: commentId, selection: nil))
        case .referenceInNewIssue: send(.referenceInNewIssue(commentId: commentId))
        case .edit: send(.startEdit(commentId: commentId))
        case .pin: send(.pinIssue)
        case .unpin: send(.unpinIssue)
        case .unhide: if let commentId { send(.unhideComment(commentId: commentId)) }
        case .delete: send(.requestDelete(commentId: commentId))
        case .hide: break
        }
    }
}

/// The "…" button of an issue or comment card.
private struct IssueItemMenu: View {
    let menu: IssueMenuView
    let commentId: String?
    let send: (IssuesInput) -> Void
    let intent: (Intent) -> Void

    var body: some View {
        Menu {
            IssueMenuItems(menu: menu, commentId: commentId, send: send, intent: intent)
        } label: {
            Image(systemName: "ellipsis")
                .frame(minWidth: 24, minHeight: 24)
                .contentShape(Rectangle())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .help("More actions")
        .accessibilityLabel("More actions")
    }
}

private extension View {
    /// The same items as the "…" menu on right-click (macOS) and long-press (iOS).
    func issueContextMenu(
        _ menu: IssueMenuView, commentId: String?,
        send: @escaping (IssuesInput) -> Void, intent: @escaping (Intent) -> Void
    ) -> some View {
        contextMenu {
            if hasMenu(menu) {
                IssueMenuItems(menu: menu, commentId: commentId, send: send, intent: intent)
            }
        }
    }

    /// "Delete this …?": names what goes and that it cannot be undone. Confirm deletes; anything
    /// else (Cancel, Esc, a tap outside) cancels.
    func issueDeleteDialog(_ delete: IssueDeleteView?, send: @escaping (IssuesInput) -> Void) -> some View {
        modifier(IssueDeleteDialog(delete: delete, send: send))
    }
}

private struct IssueDeleteDialog: ViewModifier {
    let delete: IssueDeleteView?
    let send: (IssuesInput) -> Void
    /// Set when Confirm is pressed, so the dialog's dismissal is not also read as a cancel.
    @State private var confirmed = false

    func body(content: Content) -> some View {
        content
            .confirmationDialog(
                delete?.heading ?? "", isPresented: Binding(
                    get: { delete != nil },
                    set: { shown in
                        if !shown && delete != nil && !confirmed { send(.cancelDelete) }
                    }
                ), titleVisibility: .visible
            ) {
                if let delete {
                    Button(delete.confirmLabel, role: .destructive) {
                        confirmed = true
                        send(.confirmDelete)
                    }
                    .disabled(!delete.canConfirm)
                    Button(delete.cancelLabel, role: .cancel) {}
                }
            } message: {
                if let delete { Text(delete.message) }
            }
            .onChange(of: delete == nil) { _, gone in
                if gone { confirmed = false }
            }
    }
}

/// The editor that replaces a Markdown card: the title (for the issue) and the text, with Save and
/// Cancel. A failed save leaves it open with its text.
private struct IssueEditor: View {
    let edit: IssueEditView
    let send: (IssuesInput) -> Void

    var body: some View {
        Card {
            OTVStack(alignment: .leading, spacing: .sm) {
                Text(edit.heading).otFont(.caption, weight: .medium).foregroundStyle(Tokens.Colors.textMuted)
                if let title = edit.title {
                    DraftField(label: "Title", placeholder: "Title", value: title) {
                        send(.setEditDraft(title: $0, body: nil))
                    }
                    .disabled(edit.saving)
                }
                DraftField(label: edit.heading, placeholder: edit.heading, value: edit.body, lines: 6...16) {
                    send(.setEditDraft(title: nil, body: $0))
                }
                .disabled(edit.saving)
                OTHStack(alignment: .top, spacing: .sm) {
                    if edit.saving { ProgressView().controlSize(.small) }
                    OTSpacer(minLength: .md)
                    Button(edit.cancelLabel) { send(.cancelEdit) }
                        .keyboardShortcut(.cancelAction)
                        .disabled(edit.saving)
                    ReasonButton(
                        title: edit.saveLabel, enabled: edit.canSave,
                        reason: edit.saveDisabledReason, prominent: true
                    ) { send(.saveEdit) }
                }
            }
            .otPadding(.md)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

/// "Close as duplicate": asks for the original, then closes.
private struct DuplicateSheet: View {
    let prompt: DuplicatePromptView
    let send: (IssuesInput) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Text(prompt.heading).otFont(.headline).foregroundStyle(Tokens.Colors.text)
            if let error = prompt.error { Banner(text: error, tone: .danger) }
            OTVStack(alignment: .leading, spacing: .xs) {
                Text(prompt.label).otFont(.caption, weight: .medium).foregroundStyle(Tokens.Colors.textMuted)
                DraftField(label: prompt.label, placeholder: prompt.placeholder, value: prompt.draft) {
                    send(.setDuplicateDraft(text: $0))
                }
                .disabled(prompt.submitting)
                .onSubmit { if prompt.canSubmit { send(.submitDuplicate) } }
            }
            if let original = prompt.original {
                Text(original).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            Reason(text: prompt.canSubmit ? nil : prompt.submitDisabledReason)
            OTHStack(spacing: .sm) {
                if prompt.submitting { ProgressView().controlSize(.small) }
                OTSpacer(minLength: .md)
                Button(prompt.cancelLabel) { send(.cancelDuplicate) }
                    .keyboardShortcut(.cancelAction)
                Button(prompt.submitLabel) { send(.submitDuplicate) }
                    .buttonStyle(.borderedProminent)
                    .tint(OTTheme.toneActive)
                    .disabled(!prompt.canSubmit)
            }
        }
        .otPadding(.lg)
    }
}

// MARK: - New issue

private struct NewIssueSheet: View {
    let view: NewIssueSheetView
    let picker: IssueChoicePickerView?
    let send: (IssuesInput) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Text(view.heading).otFont(.headline).foregroundStyle(Tokens.Colors.text)
            field(view.titleLabel) {
                DraftField(label: view.titleLabel, placeholder: view.titlePlaceholder, value: view.title) {
                    send(.setNewIssueTitle(text: $0))
                }
            }
            field(view.bodyLabel) {
                DraftField(
                    label: view.bodyLabel, placeholder: view.bodyPlaceholder, value: view.body, lines: 5...12
                ) { send(.setNewIssueBody(text: $0)) }
            }
            if let control = view.labelControl {
                field(view.labelsLabel) {
                    IssuePickerButton(control: control, picker: picker, send: send) {
                        if view.labels.isEmpty {
                            Text("None").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                        } else {
                            LabelChips(labels: view.labels)
                        }
                    }
                }
            }
            if let control = view.assigneeControl {
                field(view.assigneesLabel) {
                    IssuePickerButton(control: control, picker: picker, send: send) {
                        if view.assignees.isEmpty {
                            Text("Nobody").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                        }
                        ForEach(view.assignees, id: \.id) { user in
                            PickerAvatar(url: user.avatarUrl, name: user.login)
                            Text(user.login).otFont(.body)
                        }
                    }
                }
            }
            FieldError(text: view.error)
            OTHStack(spacing: .sm) {
                if view.submitting { ProgressView().controlSize(.small) }
                OTSpacer(minLength: .md)
                Button(view.cancelLabel) { send(.cancelNewIssue) }
                    .keyboardShortcut(.cancelAction)
                Button(view.submitLabel) { send(.submitNewIssue) }
                    .buttonStyle(.borderedProminent)
                    .tint(OTTheme.toneActive)
                    .disabled(!view.canSubmit)
            }
        }
        .otPadding(.lg)
    }

    private func field<Content: View>(_ label: String, @ViewBuilder content: () -> Content) -> some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(label).otFont(.caption, weight: .medium).foregroundStyle(Tokens.Colors.textMuted)
            content()
        }
    }
}
