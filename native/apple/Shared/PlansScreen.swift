// The plans list: a toolbar (title filter, Group, Sort, project picker, Loop queue), underline
// status tabs with counts, and one-line rows under group headers. The Loop queue panel sits beside
// the list on a wide window and is a sheet on a narrow one. Every label, count and enabled state
// comes from `PlansView`.

import SwiftUI

struct PlansScreen: View {
    let view: PlansView
    let send: (Intent) -> Void

    /// The Loop queue column is open (a wide window), or its sheet is up (a narrow one).
    @State private var queueOpen = true
    @State private var queueSheet = false
    private let scale = OTScale()

    var body: some View {
        GeometryReader { geometry in
            // Wide enough that the list keeps its titles beside the panel.
            let wide = geometry.size.width >= scale(.list) * 2.25
            HStack(spacing: 0) {
                PlansList(
                    view: view, send: send,
                    queueShown: wide ? queueOpen : queueSheet,
                    toggleQueue: { if wide { queueOpen.toggle() } else { queueSheet.toggle() } }
                )
                if wide && queueOpen {
                    Divider()
                    LoopQueuePanelContent(
                        panel: view.loopQueue, send: send, sheet: false, onHide: { queueOpen = false }
                    )
                    .frame(width: scale(.list))
                    .background(Tokens.Colors.surface)
                }
            }
            .sheet(isPresented: Binding(get: { !wide && queueSheet }, set: { queueSheet = $0 })) {
                LoopQueuePanelContent(
                    panel: view.loopQueue, send: send, sheet: true, onHide: { queueSheet = false }
                )
                #if os(macOS)
                .frame(minWidth: scale(.list), minHeight: scale(.list) * 2)
                #endif
                .presentationDetents([.large])
            }
        }
    }
}

private struct PlansList: View {
    let view: PlansView
    let send: (Intent) -> Void
    let queueShown: Bool
    let toggleQueue: () -> Void

    @State private var titleText: String
    @FocusState private var filterFocused: Bool

    init(view: PlansView, send: @escaping (Intent) -> Void, queueShown: Bool, toggleQueue: @escaping () -> Void) {
        self.view = view
        self.send = send
        self.queueShown = queueShown
        self.toggleQueue = toggleQueue
        _titleText = State(initialValue: view.title)
    }

    private var filtered: Bool {
        !view.title.trimmingCharacters(in: .whitespaces).isEmpty || view.projectFilter != nil || view.noProjectFilter
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            PlansToolbar(
                view: view, send: send, titleText: $titleText, filterFocused: $filterFocused,
                queueShown: queueShown, toggleQueue: toggleQueue
            )
            UnderlineTabs(
                label: "Plan status",
                tabs: view.filters.map { UnderlineTabView(label: $0.label, count: $0.count, selected: $0.selected) },
                pick: { index in
                    if view.filters.indices.contains(index) { send(.setPlanFilter(filter: view.filters[index].filter)) }
                }
            )
            if view.loading && !view.rows.isEmpty {
                // A refresh over rows already on screen: a quiet line, not a banner.
                OTHStack(spacing: .sm) {
                    ProgressView().controlSize(.small)
                    Text("Updating…").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            content
        }
        .otPadding([.horizontal, .top], .lg)
        .focusable()
        .focusEffectDisabled()
        // `/` focuses the filter from anywhere in the list; inside the field it types a slash.
        .onKeyPress("/") {
            guard !filterFocused else { return .ignored }
            filterFocused = true
            return .handled
        }
    }

    @ViewBuilder private var content: some View {
        if let message = view.emptyMessage, view.rows.isEmpty {
            if view.loading {
                ProgressView().frame(maxWidth: .infinity).otPadding(.xl)
            } else {
                OTVStack(spacing: .sm) {
                    EmptyState(icon: "tray", text: message)
                    if filtered {
                        OTHStack(spacing: .sm) {
                            if !view.title.trimmingCharacters(in: .whitespaces).isEmpty {
                                Button("Clear the filter") {
                                    titleText = ""
                                    send(.setPlanTitleFilter(title: ""))
                                }
                            }
                            if view.projectFilter != nil || view.noProjectFilter {
                                Button("Show all projects") { send(.setPlanProjectFilter(projectId: nil)) }
                            }
                        }
                    }
                }
                .frame(maxWidth: .infinity)
            }
        } else {
            ScrollView {
                OTLazyVStack(alignment: .leading, spacing: .md) {
                    if view.grouped {
                        ForEach(view.groups, id: \.label) { group in
                            PlanGroupSection(group: group, send: send)
                        }
                    } else {
                        OTLazyVStack(spacing: .xxs) {
                            ForEach(view.rows, id: \.id) { PlanListRow(row: $0, send: send) }
                        }
                    }
                    LoadMoreFooter(view: view, send: send)
                }
                .otPadding(.bottom, .lg)
            }
            .refreshable { send(.refresh) }
        }
    }
}

// MARK: - Toolbar

private struct PlansToolbar: View {
    let view: PlansView
    let send: (Intent) -> Void
    @Binding var titleText: String
    var filterFocused: FocusState<Bool>.Binding
    let queueShown: Bool
    let toggleQueue: () -> Void

    private var sortLabel: String { view.sortOptions.first { $0.selected }?.label ?? "" }

    var body: some View {
        ViewThatFits(in: .horizontal) {
            OTHStack(spacing: .sm) {
                filterField
                controls
            }
            OTVStack(alignment: .leading, spacing: .sm) {
                filterField
                controls
            }
        }
    }

    private var filterField: some View {
        OTHStack(spacing: .sm) {
            Image(systemName: "magnifyingglass").foregroundStyle(Tokens.Colors.textMuted)
            TextField("Filter plans by title", text: $titleText)
                .textFieldStyle(.plain)
                .otFont(.body)
                .focused(filterFocused)
                .onSubmit { filterFocused.wrappedValue = false }
                .onKeyPress(.escape) {
                    guard filterFocused.wrappedValue else { return .ignored }
                    filterFocused.wrappedValue = false
                    return .handled
                }
                .onChange(of: titleText) { _, new in send(.setPlanTitleFilter(title: new)) }
                .accessibilityLabel("Filter plans")
                #if os(iOS)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                #endif
            #if os(macOS)
            Text("/")
                .otFont(.caption, design: .monospaced)
                .foregroundStyle(Tokens.Colors.textMuted)
                .accessibilityHidden(true)
            #endif
        }
        .otPadding(.vertical, .xs)
        .otPadding(.horizontal, .sm)
        .otFieldSurface(focused: filterFocused.wrappedValue)
        .frame(minWidth: OTScale()(.list) / 2)
    }

    private var controls: some View {
        OTHStack(spacing: .sm) {
            Button { send(.setPlansGrouped(grouped: !view.grouped)) } label: {
                Text("Group ").foregroundStyle(Tokens.Colors.textMuted) + Text(view.grouped ? "Status" : "None")
            }
            .help(view.grouped ? "Show one flat list" : "Group rows by status")
            .accessibilityValue(view.grouped ? "Status" : "None")
            .accessibilityAddTraits(view.grouped ? .isSelected : [])
            Menu {
                Picker("Sort", selection: Binding(get: { view.sort }, set: { send(.setPlanSort(sort: $0)) })) {
                    ForEach(view.sortOptions, id: \.sort) { Text($0.label).tag($0.sort) }
                }
                .pickerStyle(.inline)
            } label: {
                Text("Sort ").foregroundStyle(Tokens.Colors.textMuted) + Text(sortLabel)
            }
            .fixedSize()
            if !view.projectChoices.isEmpty || view.projectFilter != nil || view.noProjectFilter {
                ProjectFilterButton(view: view, send: send)
            }
            Button(action: toggleQueue) {
                Text("Loop queue ").foregroundStyle(Tokens.Colors.textMuted)
                    + Text(view.loopQueue.planCount > 0 ? "\(view.loopQueue.planCount)" : "")
            }
            .help(queueShown ? "Hide the loop queue" : "Show the loop queue")
            .accessibilityAddTraits(queueShown ? .isSelected : [])
        }
        .fixedSize(horizontal: true, vertical: false)
    }
}

/// The project filter: a button showing the chosen project (its badge, or "All projects") that
/// opens the searchable project popover. Choosing a project changes only the project filter, so
/// the status tab stays.
private struct ProjectFilterButton: View {
    let view: PlansView
    let send: (Intent) -> Void
    @State private var open = false

    private var items: [PopoverItem] { projectPickerItems(choices: view.projectChoices) }
    private var selectedId: String? {
        view.noProjectFilter ? nil : (view.projectFilter?.id ?? "")
    }

    var body: some View {
        Button { open.toggle() } label: {
            OTHStack(spacing: .xs) {
                if let project = view.projectFilter {
                    ProjectBadgeView(badge: project.badge, size: .small)
                    Text(project.name).lineLimit(1)
                } else if view.noProjectFilter {
                    Text(noProjectLabel())
                } else {
                    Text("All projects")
                }
                Image(systemName: "chevron.down").otFont(.micro, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .accessibilityLabel("Filter by project")
        .pickerPresentation(isPresented: $open) {
            SearchPopoverList(
                title: "Project", placeholder: "Search projects or repositories", items: items,
                selected: selectedId,
                onSelect: { id in
                    open = false
                    send(.setPlanProjectFilter(projectId: id.isEmpty ? nil : id))
                },
                onClose: { open = false }
            ) {
                OTVStack(alignment: .leading, spacing: .xs) {
                    Button(noProjectFooter()) {
                        open = false
                        send(.setPlanNoProjectFilter(noProject: true))
                    }
                    Button("Projects") {
                        open = false
                        send(.openTab(tab: .projects))
                    }
                }
            }
            .otPadding(.md)
            .frame(minWidth: OTScale()(.list))
        }
    }
}

// MARK: - Rows

/// The end of the list: scrolling it into view asks for the next page, and a spinner shows while
/// it loads. It follows `canLoadMore`, which app-core turns off while a page is on its way, so the
/// view never asks twice for one page. It is keyed by the row count, so a page that leaves it on
/// screen still makes a fresh view whose `onAppear` asks for the page after.
private struct LoadMoreFooter: View {
    let view: PlansView
    let send: (Intent) -> Void

    var body: some View {
        if view.loadingMore {
            OTHStack(spacing: .sm) {
                ProgressView().controlSize(.small)
                Text("Loading more plans…").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            .frame(maxWidth: .infinity)
        } else if view.canLoadMore {
            Button("Load more") { send(.loadMorePlans) }
                .frame(maxWidth: .infinity)
                .id(view.rows.count)
                .onAppear { send(.loadMorePlans) }
        }
    }
}

/// One group's header (its label and count) and its rows.
private struct PlanGroupSection: View {
    let group: PlanGroupView
    let send: (Intent) -> Void

    private var tone: Tone {
        switch group.group {
        case .needsYou: .warning
        case .running: .active
        case .upNext: .neutral
        case .completed: .success
        }
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            OTHStack(spacing: .sm) {
                Text(group.label).otFont(.caption, weight: .semibold)
                Text("\(group.rows.count)").otFont(.caption).monospacedDigit()
            }
            .foregroundStyle(tone.color)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            OTLazyVStack(spacing: .xxs) {
                ForEach(group.rows, id: \.id) { PlanListRow(row: $0, send: send) }
            }
        }
    }
}

/// One plan: a status dot, the title over its meta line, the state note in its tone, progress, the
/// ⋯ menu and the inline Resume or Open when the plan needs you. The whole row opens the plan, and
/// a row that can be queued drags into the Loop queue. The title keeps its room: the note and the
/// meta line give way first.
private struct PlanListRow: View {
    let row: PlanRowView
    let send: (Intent) -> Void
    @State private var hovering = false
    private let scale = OTScale()

    var body: some View {
        OTHStack(spacing: .sm) {
            StatusDot(tone: row.state.tone, active: row.isActive)
            OTVStack(alignment: .leading, spacing: .xxs) {
                // The click on the row opens the plan; this is the keyboard's way in.
                Button { send(.openPlan(planId: row.id)) } label: {
                    Text(row.title).otFont(.body, weight: .semibold).lineLimit(1)
                }
                .buttonStyle(.plain)
                .foregroundStyle(Tokens.Colors.text)
                Text(row.meta)
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
            }
            .layoutPriority(2)
            OTSpacer(minLength: .xs)
            Text(row.state.note)
                .otFont(.caption).foregroundStyle(row.state.tone.color).lineLimit(1)
                .layoutPriority(0)
            progress
            menu
            if let action = row.action {
                Button(action.label) { send(planRowActionIntent(action: action, planId: row.id)) }
                    .disabled(action.disabledReason != nil)
                    .help(action.disabledReason ?? "")
                    .accessibilityLabel("\(action.label) \(row.title)")
                    .accessibilityHint(action.disabledReason ?? "")
                    .layoutPriority(1)
            }
        }
        .otPadding(.vertical, .xs)
        .otPadding(.horizontal, .sm)
        .background(
            hovering ? Tokens.Colors.border.opacity(Tokens.Opacity.wash) : .clear,
            in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
        )
        .contentShape(Rectangle())
        .onTapGesture { send(.openPlan(planId: row.id)) }
        .onHover { hovering = $0 }
        .modifier(PlanDrag(row: row))
        .accessibilityElement(children: .contain)
    }

    private var progress: some View {
        Group {
            if row.total == 0 {
                Text("No tasks yet").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                OTHStack(spacing: .xs) {
                    ProgressBar(value: row.progress, tone: row.state.tone == .neutral ? .active : row.state.tone)
                        .frame(width: scale(48))
                    Text("\(row.done)/\(row.total)")
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).monospacedDigit()
                }
            }
        }
        .lineLimit(1)
        .fixedSize()
        .layoutPriority(1)
    }

    private var menu: some View {
        Menu {
            if let number = row.loopQueueNumber {
                Button("In loop queue · \(number)") {}.disabled(true)
            } else {
                Button("Add to loop queue") {
                    send(.loopQueue(input: .add(planId: row.id)))
                }
                .disabled(!row.canQueue)
            }
        } label: {
            Image(systemName: "ellipsis").contentShape(Rectangle())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .help(row.canQueue || row.loopQueueNumber != nil ? "Actions" : "This plan has nothing left to run")
        .accessibilityLabel("Actions for \(row.title)")
    }
}

/// A plan that can be queued drags into the Loop queue panel.
private struct PlanDrag: ViewModifier {
    let row: PlanRowView

    func body(content: Content) -> some View {
        if row.canQueue && row.loopQueueNumber == nil {
            content.draggable(LoopDrag.payload(plan: row.id))
        } else {
            content
        }
    }
}

struct PlanRow: View {
    let row: PlanRowView

    var body: some View {
        Card {
            OTVStack(alignment: .leading, spacing: .sm) {
                OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
                    StatusDot(tone: row.tone, active: row.isActive)
                    Text(row.title)
                        .otFont(.headline)
                        .foregroundStyle(Tokens.Colors.text)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)
                    OTSpacer(minLength: .sm)
                    if let project = row.project {
                        ProjectBadgeView(badge: project.badge, size: .small)
                            .help(project.name)
                    }
                    SoftPill(text: row.statusLabel, tone: row.tone)
                }
                ProgressBar(value: row.progress, tone: row.tone == .neutral ? .active : row.tone)
                HStack {
                    Text(row.category)
                    Spacer()
                    Text(row.progressLabel)
                }
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
            }
            .otPadding(.md)
            .contentShape(Rectangle())
        }
    }
}
