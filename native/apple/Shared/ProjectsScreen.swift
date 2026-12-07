// Projects: the list (board 1), and one project's page with its plans and right rail (board 2) or,
// with no repository linked, its setup state (board 2b). Every label, tone, count and disabled
// reason comes from `ProjectsView` and `ProjectDetailView`; nothing here decides anything. The
// page's header (breadcrumb, previous and next, Copy id, Edit, the overflow menu and New plan) is
// the window toolbar, drawn from `view.toolbar` by the shell.

import SwiftUI

struct ProjectsScreen: View {
    let view: ProjectsView
    let send: (Intent) -> Void

    @State private var query = ""
    @State private var width: CGFloat = 0
    @State private var focusedRow: String?
    @FocusState private var filterFocused: Bool
    @FocusState private var listFocused: Bool
    private let scale = OTScale()

    private func input(_ input: ProjectsInput) { send(.projects(input: input)) }
    private func newProject() { send(.openProjectEditor(projectId: nil, seed: newSeed())) }

    /// A phone, or a window too narrow for the columns: a row keeps its name, open work and plans.
    private var compact: Bool {
        #if os(iOS)
        true
        #else
        width > 0 && width < scale(560)
        #endif
    }

    private var rowIds: [String] { view.groups.flatMap { $0.rows.map(\.id) } }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            header
            if let banner = view.banner {
                Banner(text: banner, tone: view.bannerTone).otPadding(.horizontal, .lg)
            }
            tabs
            list
            #if os(macOS)
            if !compact { ProjectKeyStrip(hints: view.keyHints) }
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
        .onChange(of: filterFocused) { _, focused in if !focused { listFocused = true } }
        .onChange(of: view.filter) { _, new in if !filterFocused { query = new } }
        .task { query = view.filter }
        .onKeyPress(phases: [.down, .repeat]) { press in handle(press) }
        .sheet(isPresented: Binding(
            get: { view.add != nil },
            set: { if !$0 && view.add != nil { send(.addRepository(input: .close)) } }
        )) {
            if let add = view.add { AddRepositorySheet(view: add, send: send) }
        }
    }

    // MARK: Keys

    /// J and K move along the rows, Enter opens the focused one, N is New project and `/` the
    /// filter: the keys the Dioxus list binds. Nothing happens while the filter field or a sheet has
    /// the keyboard.
    private func handle(_ press: KeyPress) -> KeyPress.Result {
        guard !filterFocused, view.add == nil, press.modifiers.isEmpty else { return .ignored }
        let repeating = press.phase == .repeat
        if press.key == .return {
            guard !repeating, let focusedRow else { return .ignored }
            send(.openProject(projectId: focusedRow))
            return .handled
        }
        switch press.characters {
        case "j": moveFocus(1)
        case "k": moveFocus(-1)
        case "n":
            guard !repeating else { return .handled }
            if view.canCreate { newProject() }
        case "/":
            guard !repeating else { return .handled }
            filterFocused = true
        default: return .ignored
        }
        return .handled
    }

    private func moveFocus(_ delta: Int) {
        let ids = rowIds
        guard !ids.isEmpty else { return }
        guard let current = focusedRow.flatMap({ ids.firstIndex(of: $0) }) else {
            focusedRow = delta > 0 ? ids.first : ids.last
            return
        }
        focusedRow = ids[max(0, min(ids.count - 1, current + delta))]
    }

    // MARK: Header

    private var header: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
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
            if !view.canCreate, let reason = view.createDisabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .otPadding(.horizontal, .lg)
        .otPadding(.vertical, .sm)
    }

    private var filterField: some View {
        FilterField(
            placeholder: "Filter by name, repository or folder", label: "Filter projects",
            text: $query, focused: $filterFocused
        )
        .onChange(of: query) { _, new in if new != view.filter { input(.setFilter(text: new)) } }
    }

    private var controls: some View {
        OTHStack(spacing: .sm) {
            RadioMenu(
                label: "Group",
                options: view.groupChoices.map { .init(value: $0.groupBy, label: $0.label, selected: $0.selected) },
                pick: { input(.setGroupBy(groupBy: $0)) }
            )
            RadioMenu(
                label: "Sort",
                options: view.sortChoices.map { .init(value: $0.sort, label: $0.label, selected: $0.selected) },
                pick: { input(.setSort(sort: $0)) }
            )
            #if os(iOS)
            OTSpacer(minLength: .sm)
            Button { send(.addRepository(input: .open(action: .addFolder))) } label: {
                Image(systemName: "folder.badge.plus")
            }
            .disabled(!view.canCreate)
            .accessibilityLabel("Add folder")
            Button(action: newProject) { Image(systemName: "plus") }
                .buttonStyle(.borderedProminent)
                .tint(OTTheme.toneActive)
                .disabled(!view.canCreate)
                .accessibilityLabel("New project")
            #else
            Button("Add folder") { send(.addRepository(input: .open(action: .addFolder))) }
                .disabled(!view.canCreate)
                .help(view.canCreate ? "" : view.createDisabledReason ?? "")
            Button(action: newProject) {
                OTHStack(spacing: .sm) {
                    Text("New project")
                    Text("N").otFont(.caption, design: .monospaced).opacity(Tokens.Opacity.outline)
                }
            }
            .buttonStyle(.borderedProminent)
            .tint(OTTheme.toneActive)
            .disabled(!view.canCreate)
            .help(view.canCreate ? "" : view.createDisabledReason ?? "")
            #endif
        }
    }

    private var tabs: some View {
        UnderlineTabs(
            label: "Projects",
            tabs: view.tabs.map {
                UnderlineTabView(
                    label: $0.label, count: $0.count, countLabel: String($0.count), selected: $0.selected,
                    dot: $0.tone
                )
            },
            pick: { index in if view.tabs.indices.contains(index) { input(.setTab(tab: view.tabs[index].tab)) } }
        )
        .otPadding(.horizontal, .lg)
    }

    // MARK: List

    @ViewBuilder private var list: some View {
        if let message = view.emptyMessage {
            EmptyState(icon: "folder", text: message)
                .frame(maxHeight: .infinity, alignment: .top)
        } else {
            ScrollViewReader { proxy in
                ScrollView {
                    OTLazyVStack(alignment: .leading, spacing: .xs) {
                        ForEach(view.groups, id: \.label) { group in
                            ProjectGroupSection(
                                group: group, columns: view.columns, compact: compact,
                                focused: focusedRow, send: send,
                                focus: { focusedRow = $0 }
                            )
                        }
                    }
                    .otPadding(.bottom, .lg)
                    .panToScroll()
                }
                .onChange(of: focusedRow) { _, id in if let id { proxy.scrollTo(id) } }
            }
        }
    }
}

/// A group's header (label in its tone, count, and its note) over its rows.
private struct ProjectGroupSection: View {
    let group: ProjectGroupView
    let columns: ProjectColumnsView
    let compact: Bool
    let focused: String?
    let send: (Intent) -> Void
    let focus: (String) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            if group.showHeader {
                OTHStack(spacing: .sm) {
                    Text(group.label).otFont(.caption, weight: .semibold)
                    Text("\(group.count)").otFont(.caption).monospacedDigit()
                    if let note = group.note {
                        Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                .foregroundStyle(group.tone.color)
                .otPadding(.horizontal, .lg)
                .otPadding(.top, .md)
                .otPadding(.bottom, .xs)
                .accessibilityElement(children: .combine)
                .accessibilityAddTraits(.isHeader)
            }
            OTLazyVStack(spacing: .xxs) {
                ForEach(group.rows, id: \.id) { row in
                    ProjectRow(row: row, columns: columns, compact: compact, focused: focused == row.id) {
                        focus(row.id)
                        send(.openProject(projectId: row.id))
                    }
                    .id(row.id)
                }
            }
        }
    }
}

/// One project on one line: badge, name with its description, the sparse open-work column, then the
/// columns every row has (repository, plans, updated). Compact keeps the model's compact row.
private struct ProjectRow: View {
    let row: ProjectRowView
    let columns: ProjectColumnsView
    let compact: Bool
    let focused: Bool
    let open: () -> Void
    @State private var hovering = false
    private let scale = OTScale()

    var body: some View {
        Button(action: open) {
            OTHStack(spacing: .md) {
                ProjectBadgeView(badge: row.badge, size: compact ? .small : .medium)
                if compact { compactBody } else { wideBody }
            }
            .otPadding(.horizontal, .lg)
            .frame(minHeight: scale(44))
            .background(focused || hovering ? Tokens.Colors.surfaceRaised : .clear)
            .overlay(alignment: .bottom) { Rectangle().fill(Tokens.Colors.border).frame(height: 1) }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(focused ? .isSelected : [])
    }

    private var compactBody: some View {
        OTHStack(spacing: .sm) {
            Text(row.compact.name).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let work = row.compact.openWork {
                Text(work.label).otFont(.caption).foregroundStyle(work.tone.color).lineLimit(1)
            }
            Text(row.compact.plansLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                .lineLimit(1)
        }
    }

    @ViewBuilder private var wideBody: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            Text(row.name).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text).lineLimit(1)
            if let description = row.description {
                Text(description).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .layoutPriority(1)
        if columns.openWork {
            Text(row.openWork?.label ?? "")
                .otFont(.body)
                .foregroundStyle(row.openWork?.tone.color ?? Tokens.Colors.textMuted)
                .lineLimit(1)
                .frame(width: scale(190), alignment: .trailing)
        }
        if columns.repository {
            Text(row.repositoryLabel ?? row.repositoriesLabel)
                .otFont(.mono)
                .foregroundStyle(row.needsSetup ? Tokens.Colors.toneWarning : Tokens.Colors.textMuted)
                .lineLimit(1)
                .frame(width: scale(130), alignment: .leading)
        }
        if columns.plans {
            Text(row.plansLabel).otFont(.body).foregroundStyle(Tokens.Colors.text).lineLimit(1)
                .frame(width: scale(70), alignment: .trailing)
        }
        if columns.updated {
            Text(row.updatedLabel ?? "").otFont(.caption).monospacedDigit()
                .foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                .frame(width: scale(56), alignment: .trailing)
        }
    }
}

// MARK: - Project page

struct ProjectDetailScreen: View {
    let view: ProjectDetailView
    let send: (Intent) -> Void
    @State private var width: CGFloat = 0
    @FocusState private var pathFocused: Bool
    private let scale = OTScale()

    private func page(_ input: ProjectDetailInput) { send(.projectDetail(input: input)) }
    private var newPlan: Intent? { view.toolbar.primary?.action.intent }

    /// Wide enough for the rail beside the plans; narrower (a phone), the rail folds under them.
    private var wide: Bool { width >= scale(640) }

    var body: some View {
        OTVStack(spacing: .xs) {
            if let banner = view.banner {
                Banner(text: banner, tone: view.bannerTone).otPadding([.horizontal, .top], .lg)
            }
            if wide {
                HStack(spacing: 0) {
                    ScrollView { main.otPadding(.lg) }.frame(maxWidth: .infinity)
                    Divider()
                    ScrollView { rail.otPadding(.lg) }.frame(width: scale(320))
                }
            } else {
                ScrollView {
                    OTVStack(alignment: .leading, spacing: .xl) {
                        main
                        rail
                    }
                    .otPadding(.lg)
                }
            }
            #if os(macOS)
            ProjectKeyStrip(hints: view.keyHints)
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
        .background(shortcuts)
        .alert(
            view.deleteConfirm?.title ?? "Delete project",
            isPresented: Binding(get: { view.deleteConfirm != nil }, set: { _ in }),
            presenting: view.deleteConfirm
        ) { confirm in
            Button(confirm.confirmLabel, role: .destructive) { send(.deleteProject) }
            Button("Cancel", role: .cancel) { page(.cancelDelete) }
        } message: { confirm in
            Text(confirm.message)
        }
    }

    /// K and J step to the previous and next project, N is New plan and Esc goes back: the page keys the Dioxus
    /// page binds. Hidden buttons, standing down while a dialog is up or a field has the keyboard.
    private var shortcuts: some View {
        ZStack {
            Button("Previous project") { page(.step(direction: .previous)) }.keyboardShortcut("k", modifiers: [])
            Button("Next project") { page(.step(direction: .next)) }.keyboardShortcut("j", modifiers: [])
            Button("New plan") { if view.canNewPlan, let newPlan { send(newPlan) } }
                .keyboardShortcut("n", modifiers: [])
            Button("Back") { send(.back) }.keyboardShortcut(.escape, modifiers: [])
        }
        .opacity(0)
        .accessibilityHidden(true)
        .disabled(view.deleteConfirm != nil || view.folders.removeConfirm != nil || pathFocused)
    }

    // MARK: Main column

    private var meta: [String] {
        var items: [String] = []
        if !view.repositories.isEmpty { items.append(view.repositories.map(\.name).joined(separator: ", ")) }
        if !view.folders.folders.isEmpty || !view.folders.loading { items.append(view.folders.foldersLabel) }
        items.append(view.plansLabel)
        return items
    }

    private var main: some View {
        OTVStack(alignment: .leading, spacing: .lg) {
            OTHStack(alignment: .top, spacing: .md) {
                ProjectBadgeView(badge: view.badge, size: .large)
                OTVStack(alignment: .leading, spacing: .xs) {
                    OTHStack(spacing: .sm) {
                        Text(view.name).otFont(.title).foregroundStyle(Tokens.Colors.text)
                            .accessibilityAddTraits(.isHeader)
                        if let setup = view.setup { SoftPill(text: setup.label, tone: .warning) }
                        if view.working || view.loading { ProgressView().controlSize(.small) }
                    }
                    if let description = view.description {
                        Text(description).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                    }
                    OTHStack(spacing: .md) {
                        ForEach(Array(meta.enumerated()), id: \.offset) { _, item in
                            Text(item).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            if let setup = view.setup {
                SetupState(view: view, setup: setup, send: send, newPlan: newPlan, focusPath: { pathFocused = true })
            } else if view.planGroups.isEmpty {
                Text("No plans in this project yet").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                    .frame(maxWidth: .infinity)
                    .otPadding(.xl)
            } else {
                ForEach(view.planGroups, id: \.label) { group in
                    ProjectPlanGroup(group: group, send: send)
                }
            }
        }
    }

    // MARK: Rail

    private var rail: some View {
        OTVStack(alignment: .leading, spacing: .xl) {
            ProjectRepositories(view: view, send: send)
            ProjectFoldersSection(view: view.folders, send: send, pathFocus: $pathFocused)
            PropertyRows(title: "Properties", rows: view.properties, send: send)
        }
    }
}

/// One group of plans: its header in its tone, the rows, and the Completed tail's toggle.
private struct ProjectPlanGroup: View {
    let group: ProjectPlanGroupView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            OTHStack(spacing: .sm) {
                Text(group.label).otFont(.body, weight: .semibold)
                Text("\(group.count)").otFont(.body).monospacedDigit()
            }
            .foregroundStyle(group.tone.color)
            .otPadding(.bottom, .xs)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            ForEach(group.rows, id: \.row.id) { row in
                ProjectPlanLine(row: row) { send(.openPlan(planId: row.row.id)) }
            }
            if group.canToggle {
                Button {
                    send(.projectDetail(input: .toggleCompleted))
                } label: {
                    Text(group.collapsed ? "Show all \(group.count) completed plans" : "Hide completed plans")
                        .otFont(.body)
                        .foregroundStyle(OTTheme.toneActive)
                }
                .buttonStyle(.plain)
                .otPadding(.top, .sm)
                .accessibilityValue(group.collapsed ? "Collapsed" : "Expanded")
            }
        }
    }
}

/// One plan: its dot, title, progress, state note and when it last changed.
private struct ProjectPlanLine: View {
    let row: ProjectPlanRowView
    let open: () -> Void
    @State private var hovering = false
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    #endif
    private let scale = OTScale()

    private var plan: PlanRowView { row.row }
    private var compact: Bool {
        #if os(iOS)
        sizeClass == .compact
        #else
        false
        #endif
    }

    var body: some View {
        Button(action: open) {
            OTHStack(spacing: .md) {
                StatusDot(tone: plan.state.tone, active: plan.isActive)
                Text(plan.title).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .layoutPriority(1)
                if !compact {
                    Group {
                        if let progress = row.progress { ProgressBar(value: progress.fraction, tone: progress.tone) }
                    }
                    .frame(width: scale(110))
                }
                Text(row.progress.map { "\($0.done)/\($0.total)" } ?? "")
                    .otFont(.body).monospacedDigit().foregroundStyle(Tokens.Colors.textMuted)
                    .frame(width: scale(36), alignment: .trailing)
                Text(plan.state.note).otFont(.body).foregroundStyle(plan.state.tone.color).lineLimit(1)
                    .frame(width: scale(compact ? 70 : 110), alignment: .leading)
                if !compact {
                    Text(Date(timeIntervalSince1970: TimeInterval(plan.updatedAtMs) / 1000)
                        .formatted(.relative(presentation: .named, unitsStyle: .abbreviated)))
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                        .frame(width: scale(80), alignment: .trailing)
                }
                Image(systemName: "chevron.right").otFont(.caption, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.textMuted)
            }
            .otPadding(.horizontal, .md)
            .frame(minHeight: scale(44))
            .background(
                plan.isActive ? OTTheme.toneActive.opacity(Tokens.Opacity.selection)
                    : hovering ? Tokens.Colors.surfaceRaised : .clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Setup state

/// A project with no repository (board 2b): the missing-folder notice and the three-step card.
private struct SetupState: View {
    let view: ProjectDetailView
    let setup: ProjectSetupView
    let send: (Intent) -> Void
    let newPlan: Intent?
    let focusPath: () -> Void


    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            if let missing = setup.missingFolder { notice(missing) }
            Card {
                VStack(spacing: 0) {
                    OTHStack(spacing: .sm) {
                        Text(setup.title).otFont(.body, weight: .semibold)
                            .foregroundStyle(Tokens.Colors.text)
                        OTSpacer(minLength: .sm)
                        Text(setup.progressLabel).otFont(.body)
                            .foregroundStyle(Tokens.Colors.textMuted)
                    }
                    .otPadding(.md)
                    ForEach(Array(setup.steps.enumerated()), id: \.offset) { index, step in
                        Divider().overlay(Tokens.Colors.border)
                        SetupStep(
                            at: index + 1, step: step, view: view, send: send, newPlan: newPlan,
                            focusPath: focusPath
                        )
                    }
                }
            }
            .accessibilityElement(children: .contain)
            .accessibilityLabel(setup.title)
        }
    }

    private func notice(_ missing: ProjectMissingFolderView) -> some View {
        OTHStack(alignment: .top, spacing: .md) {
            Circle().fill(Tokens.Colors.toneWarning).frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                .otPadding(.top, .xs)
            OTVStack(alignment: .leading, spacing: .sm) {
                Text(missing.message).otFont(.body).foregroundStyle(Tokens.Colors.text)
                if !missing.canDelete, let reason = missing.deleteDisabledReason {
                    Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                Button("Delete project") { send(.projectDetail(input: .askDelete)) }
                    .buttonStyle(.bordered)
                    .disabled(!missing.canDelete)
                    .help(missing.canDelete ? "" : missing.deleteDisabledReason ?? "")
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .otPadding(.md)
        .background(
            Tokens.Colors.toneWarning.opacity(Tokens.Opacity.wash),
            in: RoundedRectangle(cornerRadius: Tokens.Radius.md)
        )
        .overlay(
            RoundedRectangle(cornerRadius: Tokens.Radius.md)
                .stroke(Tokens.Colors.toneWarning.opacity(Tokens.Opacity.outline))
        )
        .accessibilityElement(children: .contain)
    }
}

/// One step: its number (a check once done), title, detail and what to press.
private struct SetupStep: View {
    let at: Int
    let step: ProjectSetupStepView
    let view: ProjectDetailView
    let send: (Intent) -> Void
    let newPlan: Intent?
    let focusPath: () -> Void
    @State private var choice: String?
    private let scale = OTScale()

    private var tone: Tone { step.done ? .success : step.available ? .active : .neutral }
    private var picked: String? {
        let ids = view.linkableRepositories.map(\.id)
        if let choice, ids.contains(choice) { return choice }
        return ids.first
    }

    var body: some View {
        OTHStack(alignment: .top, spacing: .md) {
            number
            OTVStack(alignment: .leading, spacing: .xs) {
                Text(step.title).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                Text(step.detail).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                if !step.done {
                    actions.otPadding(.top, .xs)
                    if let reason = step.disabledReason {
                        Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .otPadding(.md)
        .accessibilityElement(children: .contain)
    }

    private var number: some View {
        let side = scale(28)
        let color = tone == .neutral ? Tokens.Colors.textMuted : tone.color
        let dash: [CGFloat] = step.available || step.done ? [] : [3, 3]
        return ZStack {
            Circle().strokeBorder(color, style: StrokeStyle(lineWidth: 1.5, dash: dash))
            Text(step.done ? "\u{2713}" : "\(at)").otFont(.caption, weight: .semibold).foregroundStyle(color)
        }
        .frame(width: side, height: side)
        .accessibilityHidden(true)
    }

    @ViewBuilder private var actions: some View {
        switch step.kind {
        case .linkRepository:
            OTHStack(spacing: .sm) {
                if !view.linkableRepositories.isEmpty {
                    Picker("Repository to link", selection: Binding(get: { picked ?? "" }, set: { choice = $0 })) {
                        ForEach(view.linkableRepositories, id: \.id) { Text($0.name).tag($0.id) }
                    }
                    .labelsHidden()
                    .fixedSize()
                    .disabled(!step.available)
                }
                Button(step.actionLabel) { if let picked { send(.linkRepository(repositoryId: picked)) } }
                    .buttonStyle(.borderedProminent)
                    .tint(OTTheme.toneActive)
                    .disabled(!step.available || picked == nil)
                    .help(step.disabledReason ?? "")
            }
        case .addFolder:
            OTHStack(spacing: .sm) {
                Button(step.actionLabel) {
                    if view.folders.usesPanel { send(.projectFolders(input: .addFolder)) } else { focusPath() }
                }
                .buttonStyle(.bordered)
                .disabled(!step.available)
                Button("Import workspace") {
                    if view.folders.usesPanel { send(.projectFolders(input: .importWorkspace)) } else { focusPath() }
                }
                .buttonStyle(.bordered)
                .disabled(!view.folders.canImport)
            }
        case .writeFirstPlan:
            Button(step.actionLabel) { if let newPlan { send(newPlan) } }
                .buttonStyle(.borderedProminent)
                .tint(OTTheme.toneActive)
                .disabled(!step.available)
                .help(step.disabledReason ?? "")
        }
    }
}

// MARK: - Rail: repositories

/// The rail's Repositories: each linked repository (open, Unlink), the link picker and "Link a
/// repository".
private struct ProjectRepositories: View {
    let view: ProjectDetailView
    let send: (Intent) -> Void
    /// The repository picked to link; the first choice stands until another is picked.
    @State private var linkChoice: String?

    private var chosen: String? {
        let ids = view.linkableRepositories.map(\.id)
        if let linkChoice, ids.contains(linkChoice) { return linkChoice }
        return ids.first
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            RailHead(title: "Repositories") {
                Text("\(view.repositories.count)").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            }
            if let empty = view.repositoriesEmptyLabel {
                Text(empty).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            }
            ForEach(view.repositories, id: \.id) { repo in card(repo) }
            if !view.linkableRepositories.isEmpty {
                Picker("Repository to link", selection: Binding(get: { chosen ?? "" }, set: { linkChoice = $0 })) {
                    ForEach(view.linkableRepositories, id: \.id) { Text($0.name).tag($0.id) }
                }
                .labelsHidden()
                .frame(maxWidth: .infinity)
                .disabled(!view.canLink)
                .help(view.canLink ? "" : view.linkDisabledReason ?? "")
            }
            Button { if let chosen { send(.linkRepository(repositoryId: chosen)) } } label: {
                Text("Link a repository").otFont(.body).foregroundStyle(OTTheme.toneActive)
                    .frame(maxWidth: .infinity)
                    .otPadding(.vertical, .sm)
                    .overlay(
                        RoundedRectangle(cornerRadius: Tokens.Radius.md)
                            .strokeBorder(Tokens.Colors.border, style: StrokeStyle(lineWidth: 1, dash: [3, 3]))
                    )
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!view.canLink || chosen == nil)
            .opacity(view.canLink && chosen != nil ? 1 : Tokens.Opacity.disabled)
            .help(view.canLink ? "" : view.linkDisabledReason ?? "")
            if !view.canLink, let reason = view.linkDisabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }

    private func card(_ repo: ProjectRepositoryRowView) -> some View {
        RailCard {
            OTVStack(alignment: .leading, spacing: .xs) {
                Button { send(.openRepository(repositoryId: repo.id)) } label: {
                    OTHStack(spacing: .sm) {
                        Image(systemName: "building.2").foregroundStyle(Tokens.Colors.textMuted)
                        Text(repo.name).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                            .lineLimit(1)
                        if repo.archived { SoftPill(text: "Archived", tone: .neutral) }
                        if let missing = repo.missingLabel { SoftPill(text: missing, tone: .warning) }
                        OTSpacer(minLength: .sm)
                        Image(systemName: "chevron.right").otFont(.caption, weight: .semibold)
                            .foregroundStyle(Tokens.Colors.textMuted)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                if let url = repo.remoteUrl {
                    Text(url).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(2)
                }
                RailLink(
                    title: "Unlink", enabled: repo.canUnlink, reason: repo.unlinkDisabledReason,
                    label: "Unlink \(repo.name)"
                ) { send(.unlinkRepository(repositoryId: repo.id)) }
                if !repo.canUnlink, let reason = repo.unlinkDisabledReason {
                    Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
        }
    }
}
