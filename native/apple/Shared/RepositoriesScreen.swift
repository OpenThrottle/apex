// Repositories: the list (board 3) and one repository's page (board 4). Every label, tone, count and
// disabled reason comes from `RepositoriesView` and `RepositoryDetailView`; nothing here decides
// anything. The page's header (breadcrumb, previous and next, Issues, Open on GitHub, the overflow
// menu and Start a thread) is the window toolbar, drawn from `view.toolbar` by the shell.

import SwiftUI

struct RepositoriesScreen: View {
    let view: RepositoriesView
    let send: (Intent) -> Void

    @State private var query = ""
    @State private var width: CGFloat = 0
    @State private var focusedRow: String?
    @FocusState private var filterFocused: Bool
    @FocusState private var listFocused: Bool
    private let scale = OTScale()

    private func input(_ input: RepositoriesInput) { send(.repositories(input: input)) }
    private func add(_ item: AddActionView) { send(.addRepository(input: .open(action: item.action))) }

    /// A phone, or a window too narrow for the columns: a row keeps its name, open work and checkouts.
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
            if !compact { KeyStrip(hints: view.keyHints.map { ($0.keys, $0.label) }) }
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

    /// J and K move along the rows, Enter opens the focused one, N is the primary add action and `/`
    /// the filter: the keys the Dioxus list binds. Nothing happens while the filter field or a sheet
    /// has the keyboard.
    private func handle(_ press: KeyPress) -> KeyPress.Result {
        guard !filterFocused, view.add == nil, press.modifiers.isEmpty else { return .ignored }
        let repeating = press.phase == .repeat
        if press.key == .return {
            guard !repeating, let focusedRow else { return .ignored }
            send(.openRepository(repositoryId: focusedRow))
            return .handled
        }
        switch press.characters {
        case "j": moveFocus(1)
        case "k": moveFocus(-1)
        case "n":
            guard !repeating else { return .handled }
            if view.addPrimary.enabled { add(view.addPrimary) }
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
        .otPadding(.horizontal, .lg)
        .otPadding(.vertical, .sm)
    }

    private var filterField: some View {
        FilterField(
            placeholder: view.filterPlaceholder, label: view.filterLabel,
            text: $query, focused: $filterFocused
        )
        .onChange(of: query) { _, new in if new != view.filter { input(.setFilter(text: new)) } }
    }

    private var controls: some View {
        OTHStack(spacing: .sm) {
            RadioMenu(
                label: view.groupLabel,
                options: view.groupChoices.map { .init(value: $0.groupBy, label: $0.label, selected: $0.selected) },
                pick: { input(.setGroupBy(groupBy: $0)) }
            )
            RadioMenu(
                label: view.sortLabel,
                options: view.sortChoices.map { .init(value: $0.sort, label: $0.label, selected: $0.selected) },
                pick: { input(.setSort(sort: $0)) }
            )
            #if os(iOS)
            OTSpacer(minLength: .sm)
            #endif
            splitAdd
        }
    }

    /// The clone button: the first action runs on a click (N), the chevron lists the others.
    @ViewBuilder private var splitAdd: some View {
        let primary = view.addPrimary
        let label = OTHStack(spacing: .sm) {
            #if os(iOS)
            Image(systemName: "plus")
            #else
            Text(primary.label)
            Text("N").otFont(.caption, design: .monospaced).opacity(Tokens.Opacity.outline)
            #endif
        }
        if view.addSecondary.isEmpty {
            Button { add(primary) } label: { label }
                .buttonStyle(.borderedProminent)
                .tint(OTTheme.toneActive)
                .disabled(!primary.enabled)
                .help(primary.disabledReason ?? "")
                .accessibilityLabel(primary.label)
        } else {
            Menu {
                ForEach(Array(view.addSecondary.enumerated()), id: \.offset) { _, item in
                    Button(item.label) { add(item) }
                        .disabled(!item.enabled)
                        .help(item.disabledReason ?? "")
                }
            } label: {
                label
            } primaryAction: {
                if primary.enabled { add(primary) }
            }
            #if os(macOS)
            .menuStyle(.borderedButton)
            #endif
            .buttonStyle(.borderedProminent)
            .tint(OTTheme.toneActive)
            .fixedSize()
            .help(primary.disabledReason ?? "")
            .accessibilityLabel(primary.label)
        }
    }

    private var tabs: some View {
        UnderlineTabs(
            label: view.tabsLabel,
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
            ScrollView {
                OTVStack(spacing: .md) {
                    EmptyState(icon: "building.2", text: message)
                    OTHStack(alignment: .top, spacing: .md) {
                        ForEach(Array(view.emptyActions.enumerated()), id: \.offset) { _, item in
                            ReasonButton(
                                title: item.label, enabled: item.enabled, reason: item.disabledReason,
                                prominent: item.action == .addFolder
                            ) { add(item) }
                        }
                    }
                }
                .frame(maxWidth: .infinity)
            }
        } else {
            ScrollViewReader { proxy in
                ScrollView {
                    OTLazyVStack(alignment: .leading, spacing: .xs) {
                        ForEach(view.groups, id: \.label) { group in
                            RepositoryGroupSection(
                                group: group, view: view, compact: compact, focused: focusedRow, send: send,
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

/// An owner's header (label in its tone and count) over its rows.
private struct RepositoryGroupSection: View {
    let group: RepositoryGroupView
    let view: RepositoriesView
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
                    RepositoryRow(row: row, view: view, compact: compact, focused: focused == row.id) {
                        focus(row.id)
                        send(.openRepository(repositoryId: row.id))
                    } send: { send($0) }
                    .id(row.id)
                }
            }
        }
    }
}

/// One repository on one line: icon, owner and name, the sparse open-work column, then the columns
/// every row has (default branch, checkouts, project badges, updated). Compact keeps the model's
/// compact row: owner and name, open work and checkouts.
private struct RepositoryRow: View {
    let row: RepositoryRowView
    let view: RepositoriesView
    let compact: Bool
    let focused: Bool
    let open: () -> Void
    let send: (Intent) -> Void
    @State private var hovering = false
    private let scale = OTScale()

    private var columns: RepositoryColumnsView { view.columns }

    var body: some View {
        OTHStack(spacing: .md) {
            Image(systemName: "building.2")
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.textMuted)
                .frame(width: scale(20))
                .accessibilityHidden(true)
            if compact { compactBody } else { wideBody }
        }
        .otPadding(.horizontal, .lg)
        .frame(minHeight: scale(44))
        .background(focused || hovering ? Tokens.Colors.surfaceRaised : .clear)
        .overlay(alignment: .bottom) { Rectangle().fill(Tokens.Colors.border).frame(height: 1) }
        .contentShape(Rectangle())
        .onTapGesture(perform: open)
        .onHover { hovering = $0 }
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(focused ? [.isButton, .isSelected] : .isButton)
        .accessibilityAction(named: view.openLabel, open)
    }

    private func name(_ owner: String?, _ name: String) -> some View {
        OTHStack(spacing: .xs) {
            if let owner {
                Text("\(owner) /").otFont(.body).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
            }
            Text(name).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text).lineLimit(1)
            if row.archived { SoftPill(text: view.archivedLabel, tone: .neutral) }
        }
    }

    private var compactBody: some View {
        OTHStack(spacing: .sm) {
            name(row.compact.owner, row.compact.name)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let work = row.compact.openWork {
                Text(work.label).otFont(.caption).foregroundStyle(work.tone.color).lineLimit(1)
            }
            if let label = row.compact.checkoutsLabel {
                Text(label).otFont(.caption).foregroundStyle(checkoutsColor).lineLimit(1)
            }
        }
    }

    private var checkoutsColor: Color {
        if row.missingCheckoutCount > 0 { return Tokens.Colors.toneWarning }
        return row.checkoutCount == 0 ? Tokens.Colors.textMuted : Tokens.Colors.text
    }

    @ViewBuilder private var wideBody: some View {
        name(row.owner, row.name)
            .frame(maxWidth: .infinity, alignment: .leading)
            .layoutPriority(1)
        if columns.openWork {
            Text(row.openWork?.label ?? "")
                .otFont(.body)
                .foregroundStyle(row.openWork?.tone.color ?? Tokens.Colors.textMuted)
                .lineLimit(1)
                .frame(width: scale(190), alignment: .trailing)
        }
        if columns.defaultBranch {
            Text(row.defaultBranch ?? "").otFont(.mono).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                .frame(width: scale(90), alignment: .leading)
        }
        if columns.checkouts {
            Text(row.checkoutsLabel ?? "").otFont(.body).foregroundStyle(checkoutsColor).lineLimit(1)
                .frame(width: scale(100), alignment: .leading)
        }
        if columns.projects {
            projects.frame(width: scale(150), alignment: .trailing)
        }
        if columns.updated {
            Text(row.updatedLabel ?? "").otFont(.caption).monospacedDigit()
                .foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                .frame(width: scale(56), alignment: .trailing)
        }
    }

    @ViewBuilder private var projects: some View {
        if let addToProject = row.addToProject {
            Menu {
                ForEach(view.projectChoices, id: \.projectId) { choice in
                    Button {
                        send(.repositories(input: .addToProject(repositoryId: row.id, projectId: choice.projectId)))
                    } label: {
                        Text(choice.name)
                    }
                }
            } label: {
                Text(addToProject.label).otFont(.body).foregroundStyle(OTTheme.toneActive)
            }
            .menuStyle(.button)
            .buttonStyle(.plain)
            .menuIndicator(.hidden)
            .fixedSize()
            .disabled(!addToProject.enabled)
            .help(addToProject.disabledReason ?? "")
        } else if !row.visibleProjects.isEmpty {
            HStack(spacing: -scale(.xxs)) {
                ForEach(Array(row.visibleProjects.enumerated()), id: \.offset) { _, badge in
                    ProjectBadgeView(badge: badge, size: .small).ringed()
                }
                if row.moreProjects > 0 {
                    Text("+\(row.moreProjects)")
                        .otFont(.caption, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(1)
                        .otPadding(.horizontal, .xs)
                        .frame(minHeight: scale(20))
                        .background(Tokens.Colors.border, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
                        .ringed()
                }
            }
            .fixedSize()
            .help(row.projectNames.joined(separator: "\n"))
        }
    }
}

private extension View {
    /// A ring in the surface colour, so overlapping badges stay apart.
    func ringed() -> some View {
        otPadding(.xxs)
            .background(Tokens.Colors.surface, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
    }
}

// MARK: - Repository page

struct RepositoryDetailScreen: View {
    let view: RepositoryDetailView
    let send: (Intent) -> Void
    @State private var width: CGFloat = 0
    @FocusState private var renameFocused: Bool
    private let scale = OTScale()

    private func page(_ input: RepositoryDetailInput) { send(.repositoryDetail(input: input)) }

    /// Wide enough for the rail beside the tab's cards; narrower (a phone), the rail folds under them.
    private var wide: Bool { width >= scale(640) }

    var body: some View {
        // A skill open over the repository is its own screen (its toolbar is the window's).
        if let skill = view.skill {
            SkillDetailScreen(view: skill, send: send)
        } else {
            page
        }
    }

    private var page: some View {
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
            if view.tab == .skills {
                KeyStrip(hints: view.skills.keyHints.map { ($0.key ?? "", $0.label) })
            } else {
                KeyStrip(hints: view.keyHints.map { ($0.keys, $0.label) })
            }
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
            view.deleteConfirm?.title ?? "Delete repository",
            isPresented: Binding(get: { view.deleteConfirm != nil }, set: { _ in }),
            presenting: view.deleteConfirm
        ) { confirm in
            Button(confirm.confirmLabel, role: .destructive) { send(.deleteRepository) }
            Button(confirm.cancelLabel, role: .cancel) { page(.cancelDelete) }
        } message: { confirm in
            Text(confirm.message)
        }
    }

    /// K and J step to the previous and next repository and Esc goes back: the page keys the Dioxus
    /// page binds. Hidden buttons, standing down while a dialog is up or a field has the keyboard.
    private var shortcuts: some View {
        ZStack {
            // On the Skills tab J and K move along the skills instead.
            if view.tab != .skills {
                Button("Previous repository") { page(.step(direction: .previous)) }
                    .keyboardShortcut("k", modifiers: [])
                Button("Next repository") { page(.step(direction: .next)) }
                    .keyboardShortcut("j", modifiers: [])
            }
            Button("Back") { send(.back) }.keyboardShortcut(.escape, modifiers: [])
        }
        .opacity(0)
        .accessibilityHidden(true)
        .disabled(view.deleteConfirm != nil || view.publish?.open == true || renameFocused)
    }

    // MARK: Main column

    private var main: some View {
        OTVStack(alignment: .leading, spacing: .lg) {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(spacing: .sm) {
                    (Text(view.owner.map { "\($0) / " } ?? "").foregroundColor(Tokens.Colors.textMuted)
                        + Text(view.name).foregroundColor(Tokens.Colors.text))
                        .otFont(.title)
                        .accessibilityAddTraits(.isHeader)
                    if view.archived { SoftPill(text: view.labels.archived, tone: .neutral) }
                    if view.working || view.loading { ProgressView().controlSize(.small) }
                }
                if let label = view.busyLabel {
                    Text(label).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                }
                OTHStack(spacing: .md) {
                    ForEach(Array(view.meta.enumerated()), id: \.offset) { _, item in
                        Text(item.text).otFont(item.mono ? .mono : .caption)
                            .foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
            }
            UnderlineTabs(
                label: view.labels.tabs,
                tabs: view.tabs.map {
                    UnderlineTabView(
                        label: $0.label, count: $0.count, countLabel: $0.count.map { String($0) },
                        selected: $0.selected, dot: nil
                    )
                },
                inset: .sm,
                pick: { index in
                    if view.tabs.indices.contains(index) { page(.setTab(tab: view.tabs[index].tab)) }
                }
            )
            switch view.tab {
            case .agentSetup:
                McpRepositoryBlock(view: view.mcp, send: send)
                #if os(macOS)
                ActionsBlock(view: view.actions, send: send)
                #endif
                SkillsCardBlock(view: view.skillsCard, send: send)
            case .skills:
                SkillsTab(view: view.skills, send: send)
            case .checkouts:
                checkoutsCard
            }
        }
    }

    private func pageLine<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            content()
                .otPadding(.horizontal, .lg)
                .otPadding(.vertical, .md)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    /// The Checkouts tab: one row per checkout, with its kind, its path and its branch.
    private var checkoutsCard: some View {
        PageCard(title: view.labels.checkoutsTitle, note: view.busyLabel) {
            if view.checkouts.isEmpty {
                pageLine {
                    Text(view.labels.checkoutsEmpty)
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
            ForEach(view.checkouts, id: \.id) { checkout in
                pageLine {
                    OTVStack(alignment: .leading, spacing: .xs) {
                        OTHStack(spacing: .sm) {
                            Text(checkout.name).otFont(.body, weight: .semibold)
                                .foregroundStyle(Tokens.Colors.text)
                            SoftPill(text: checkout.kindLabel, tone: .neutral)
                            if checkout.busy { SoftPill(text: view.labels.inUse, tone: .neutral) }
                        }
                        Text(checkout.path).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                            .textSelection(.enabled)
                        if let label = checkout.branchLabel {
                            Text(label).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        }
                    }
                }
            }
        }
    }

    // MARK: Rail

    @ViewBuilder private var rail: some View {
        if view.tab == .skills {
            SkillsRail(view: view.skills, send: send)
        } else {
            RepositoryRail(view: view, send: send, renameFocus: $renameFocused)
                .id(view.repositoryId)
        }
    }
}

/// The right rail: properties (with an inline rename), projects, checkouts, and the Archive and
/// Delete actions, each disabled one saying why in text.
private struct RepositoryRail: View {
    let view: RepositoryDetailView
    let send: (Intent) -> Void
    var renameFocus: FocusState<Bool>.Binding
    @State private var renaming = false
    @State private var draft = ""

    private var properties: RepositoryPropertiesView { view.properties }
    private var newName: String { draft.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var unchanged: Bool { newName.isEmpty || newName == properties.name }

    private func rename() {
        guard !unchanged, properties.canRename else { return }
        send(.renameRepository(name: newName))
        renaming = false
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xl) {
            propertiesSection
            projectsSection
            checkoutsSection
            actionsSection
        }
    }

    private func row<Value: View>(_ label: String, @ViewBuilder _ value: () -> Value) -> some View {
        OTHStack(spacing: .md) {
            Text(label).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            OTSpacer(minLength: .sm)
            value()
        }
    }

    private var propertiesSection: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            RailHead(title: view.labels.propertiesTitle) { EmptyView() }
            row(view.labels.name) {
                if renaming {
                    OTHStack(spacing: .sm) {
                        TextField(view.labels.renameField, text: $draft)
                            .otField()
                            .focused(renameFocus)
                            .onSubmit { rename() }
                            .onKeyPress(.escape) {
                                renaming = false
                                return .handled
                            }
                        Button(view.labels.save) { rename() }
                            .buttonStyle(.bordered)
                            .disabled(!properties.canRename || unchanged)
                    }
                } else {
                    Text(properties.name).otFont(.body).foregroundStyle(Tokens.Colors.text)
                    RailLink(
                        title: view.labels.rename, enabled: properties.canRename, reason: properties.renameDisabledReason
                    ) {
                        draft = properties.name
                        renaming = true
                        renameFocus.wrappedValue = true
                    }
                }
            }
            if !properties.canRename, let reason = properties.renameDisabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            row(view.labels.host) { Text(properties.host).otFont(.body).foregroundStyle(Tokens.Colors.text) }
            if let branch = properties.defaultBranch {
                row(view.labels.defaultBranch) { Text(branch).otFont(.mono).foregroundStyle(Tokens.Colors.text) }
            }
            if let tracker = properties.issueTracker {
                row(view.labels.issueTracker) { Text(tracker).otFont(.body).foregroundStyle(Tokens.Colors.text) }
            }
            if let url = properties.remoteUrl {
                Button { send(.copyText(text: url, label: properties.copyRemoteName)) } label: {
                    OTHStack(spacing: .sm) {
                        Text(url).otFont(.mono).foregroundStyle(Tokens.Colors.text)
                            .lineLimit(1).truncationMode(.tail)
                        OTSpacer(minLength: .sm)
                        Text(properties.copyRemoteLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                            .fixedSize()
                    }
                    .otPadding(.horizontal, .sm)
                    .otPadding(.vertical, .xs)
                    .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
                    .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .disabled(!properties.canCopyRemote)
                .accessibilityLabel(properties.copyRemoteAccessibility)
            }
        }
    }

    private var projectsSection: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            RailHead(title: view.labels.projectsTitle) {
                Text("\(view.projects.count)").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            }
            if view.projects.isEmpty {
                Text(view.labels.projectsEmpty).otFont(.body)
                    .foregroundStyle(Tokens.Colors.textMuted)
            }
            ForEach(view.projects, id: \.id) { project in
                Button { send(.openProject(projectId: project.id)) } label: {
                    RailCard {
                        OTHStack(spacing: .md) {
                            ProjectBadgeView(badge: project.badge, size: .small)
                            Text(project.name).otFont(.body, weight: .semibold)
                                .foregroundStyle(Tokens.Colors.text).lineLimit(1)
                            OTSpacer(minLength: .sm)
                            Image(systemName: "chevron.right").otFont(.caption, weight: .semibold)
                                .foregroundStyle(Tokens.Colors.textMuted)
                        }
                        .contentShape(Rectangle())
                    }
                }
                .buttonStyle(.plain)
            }
        }
    }

    private var checkoutsSection: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            RailHead(title: view.labels.checkoutsTitle) {
                Text("\(view.checkouts.count)").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            }
            if view.checkouts.isEmpty {
                Text(view.labels.railCheckoutsEmpty).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            }
            ForEach(view.checkouts, id: \.id) { checkout in
                RailCard {
                    OTVStack(alignment: .leading, spacing: .xs) {
                        Text(checkout.path).otFont(.mono).foregroundStyle(Tokens.Colors.text)
                            .textSelection(.enabled)
                        Text(checkout.railDetail)
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
            }
        }
    }

    private var actionsSection: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            if let publish = view.publish { PublishButton(view: publish, send: send) }
            OTHStack(spacing: .sm) {
                if view.archived {
                    Button(view.labels.unarchive) { send(.unarchiveRepository) }
                        .disabled(!view.canUnarchive)
                        .help(view.unarchiveDisabledReason ?? "")
                } else {
                    Button(view.labels.archive) { send(.archiveRepository) }
                        .disabled(!view.canArchive)
                        .help(view.archiveDisabledReason ?? "")
                }
                Button(view.labels.delete) { send(.repositoryDetail(input: .askDelete)) }
                    .disabled(!view.canDelete)
                    .help(view.deleteDisabledReason ?? "")
            }
            .buttonStyle(.bordered)
            ForEach(Array(view.labels.actionNotes.enumerated()), id: \.offset) { _, note in
                reasonText(note)
            }
        }
        .otPadding(.top, .md)
        .overlay(alignment: .top) { Rectangle().fill(Tokens.Colors.border).frame(height: 1) }
    }

    private func reasonText(_ text: String) -> some View {
        Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            .fixedSize(horizontal: false, vertical: true)
    }
}
