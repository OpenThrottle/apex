// One plan: its fields, ordered tasks and runs, with start/cancel (each disabled with its reason).

import SwiftUI

struct PlanDetailScreen: View {
    let view: PlanDetailView
    let send: (Intent) -> Void
    /// Whether the dock's text field has focus (plan screens have no key shortcuts to stand down).
    @State private var dockFocused = false

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                header
                UnderlineTabs(label: "Plan sections", tabs: view.tabs) { index in
                    if let tab = planTabAt(index: UInt32(index)) { send(.setPlanTab(tab: tab)) }
                }
                switch view.tab {
                case .tasks: tasksTab
                case .brief: briefTab
                case .runs: runsTab
                case .output: outputTab
                }
            }
            .otPadding(.lg)
            .otMaxWidth(.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .chatDock(view.dock, focused: $dockFocused, send: send)
        .detailInspector(open: view.inspectorOpen, send: send) {
            RunConfigSection(config: view.runConfig, send: send)
            latestRun
            OTVStack(alignment: .leading, spacing: .sm) {
                SectionHeader(text: "Properties")
                fields
            }
            if let edit = view.projectEdit { ProjectPicker(edit: edit, send: send) }
        }
    }

    // MARK: Header

    /// The title and status, the meta line and one progress segment per task.
    private var header: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
                Text(view.title).otFont(.title).foregroundStyle(Tokens.Colors.text)
                if !view.pillLabel.isEmpty { Pill(text: view.pillLabel, tone: view.pillTone) }
            }
            if !view.meta.isEmpty || view.updatedAtMs > 0 {
                OTHStack(spacing: .sm) {
                    ForEach(Array(view.meta.enumerated()), id: \.offset) { _, item in
                        Text(item)
                    }
                    if view.updatedAtMs > 0 { Text("Updated \(formatDate(ms: view.updatedAtMs))") }
                }
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
            }
            if !view.segments.isEmpty {
                OTHStack(spacing: .sm) {
                    OTHStack(spacing: .xxs) {
                        ForEach(Array(view.segments.enumerated()), id: \.offset) { _, segment in
                            Capsule()
                                .fill(segment.filled ? segment.tone.color : Tokens.Colors.border)
                                .frame(height: 6)
                                .help(segment.label)
                        }
                    }
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(view.progressLabel)
                    Text(view.progressLabel)
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .fixedSize()
                }
            }
        }
    }

    // MARK: Tabs

    /// The tasks under their waves; a banner over them while a run is live or lost contact.
    private var tasksTab: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            if let banner = view.runBanner { RunBannerRow(banner: banner, planId: view.planId, send: send) }
            if view.taskGroups.allSatisfy({ $0.rows.isEmpty }) {
                Text("This plan has no tasks yet").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                ForEach(Array(view.taskGroups.enumerated()), id: \.offset) { _, group in
                    OTVStack(alignment: .leading, spacing: .xs) {
                        if group.header != nil || group.note != nil {
                            OTHStack(spacing: .sm) {
                                Text(group.header ?? "").otFont(.caption, weight: .semibold)
                                    .accessibilityAddTraits(.isHeader)
                                OTSpacer(minLength: .sm)
                                Text(group.note ?? "").otFont(.caption)
                            }
                            .foregroundStyle(Tokens.Colors.textMuted)
                        }
                        Card {
                            VStack(spacing: 0) {
                                ForEach(Array(group.rows.enumerated()), id: \.element.id) { index, task in
                                    if index > 0 { Divider().overlay(Tokens.Colors.border) }
                                    Button { send(.openTask(planId: view.planId, taskId: task.id)) } label: {
                                        TaskDetailRow(task: task)
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// The plan's description, in Markdown.
    @ViewBuilder private var briefTab: some View {
        if view.summary == nil && view.descriptionDoc == nil {
            Text("This plan has no description").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
        } else {
            OTVStack(alignment: .leading, spacing: .md) {
                if let summary = view.summary {
                    Text(summary).otFont(.body).foregroundStyle(Tokens.Colors.text)
                }
                if let doc = view.descriptionDoc {
                    MarkdownView(doc: doc, references: view.references) { send(.openReference(id: $0)) }
                }
            }
        }
    }

    @ViewBuilder private var runsTab: some View {
        if view.runs.isEmpty {
            Text("No runs yet").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
        } else {
            Card {
                VStack(spacing: 0) {
                    ForEach(Array(view.runs.enumerated()), id: \.element.id) { index, run in
                        if index > 0 { Divider().overlay(Tokens.Colors.border) }
                        Button { send(.openRun(planId: view.planId, runId: run.id)) } label: {
                            RunRow(run: run)
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        }
    }

    /// A plan's output is each run's: this points at the newest run, where it streams.
    @ViewBuilder private var outputTab: some View {
        if let run = view.latestRun {
            OTVStack(alignment: .leading, spacing: .md) {
                Text("The agent's output is recorded per run. The newest one is \(run.statusLabel).")
                    .otFont(.body).foregroundStyle(Tokens.Colors.text)
                Button("Open output") { send(.openRun(planId: view.planId, runId: run.id)) }
                    .buttonStyle(.bordered)
            }
        } else {
            Text("No output yet: run the plan to see it here")
                .otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
        }
    }

    // MARK: Inspector

    @ViewBuilder private var latestRun: some View {
        if let run = view.latestRun {
            OTVStack(alignment: .leading, spacing: .sm) {
                SectionHeader(text: "Latest run")
                Button { send(.openRun(planId: view.planId, runId: run.id)) } label: {
                    Card {
                        OTVStack(alignment: .leading, spacing: .xs) {
                            OTHStack(spacing: .sm) {
                                StatusDot(tone: run.tone, active: run.isActive)
                                Text(run.statusLabel).otFont(.body, weight: .semibold)
                                    .foregroundStyle(run.tone.color)
                                Text(formatDate(ms: run.createdAtMs)).otFont(.caption)
                                    .foregroundStyle(Tokens.Colors.textMuted)
                            }
                            Text([run.driver, run.model].compactMap { $0 }.joined(separator: " · "))
                                .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                            if let branch = run.branch {
                                Text(branch).otFont(.caption, design: .monospaced)
                                    .foregroundStyle(Tokens.Colors.textMuted)
                            }
                        }
                        .otPadding(.md)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
    }

    private var fields: some View {
        Card {
            VStack(spacing: 0) {
                FieldRow(label: "Author", value: view.author)
                FieldRow(label: "Category", value: view.category)
                if let assignee = view.assignee { FieldRow(label: "Assignee", value: assignee) }
                projectRow
                if let repository = view.repository { FieldRow(label: "Repository", value: repository) }
                FieldRow(label: "Created", value: formatDate(ms: view.createdAtMs))
                FieldRow(label: "Updated", value: formatDate(ms: view.updatedAtMs), last: true)
            }
        }
    }

    private var projectRow: some View {
        VStack(spacing: 0) {
            HStack(alignment: .center) {
                Text("Project").otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                OTSpacer(minLength: .lg)
                if let project = view.project {
                    ProjectLabel(project: project)
                } else {
                    ActionButton(
                        title: "Add to a project", enabled: view.canChangeProject && view.projectEdit == nil,
                        reason: view.changeProjectDisabledReason, prominent: false, destructive: false
                    ) { send(.changePlanProject) }
                }
            }
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            Divider().overlay(Tokens.Colors.border)
        }
    }
}

/// The banner over the tasks while a run is live or lost contact, with its action.
private struct RunBannerRow: View {
    let banner: RunBannerView
    let planId: String
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .sm) {
            StatusDot(tone: banner.tone)
            OTVStack(alignment: .leading, spacing: .xxs) {
                Text(banner.title).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                Text(banner.message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            OTSpacer(minLength: .sm)
            Button(banner.actionLabel) { send(.openRun(planId: planId, runId: banner.runId)) }
                .buttonStyle(.bordered)
        }
        .otPadding(.md)
        .background(banner.tone.color.opacity(Tokens.Opacity.selection), in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(banner.tone.color))
        .accessibilityElement(children: .combine)
    }
}

private struct ActionButton: View {
    let title: String
    let enabled: Bool
    let reason: String?
    let prominent: Bool
    var destructive = true
    let action: () -> Void

    var body: some View {
        OTVStack(alignment: .trailing, spacing: .xs) {
            if prominent {
                Button(title, action: action)
                    .buttonStyle(.borderedProminent)
                    .tint(OTTheme.toneActive)
                    .disabled(!enabled)
            } else {
                Button(title, role: destructive ? .destructive : nil, action: action)
                    .buttonStyle(.bordered)
                    .disabled(!enabled)
            }
            if !enabled, let reason {
                Text(reason)
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .frame(maxWidth: 220, alignment: .trailing)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

/// A label and its value, as one row of a fields card.
struct FieldRow: View {
    let label: String
    let value: String
    var last = false

    var body: some View {
        VStack(spacing: 0) {
            HStack(alignment: .firstTextBaseline) {
                Text(label).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                OTSpacer(minLength: .lg)
                Text(value).otFont(.body).foregroundStyle(Tokens.Colors.text)
                    .multilineTextAlignment(.trailing)
                    .textSelection(.enabled)
            }
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            if !last { Divider().overlay(Tokens.Colors.border) }
        }
    }
}

private struct TaskDetailRow: View {
    let task: PlanTaskRowView

    var body: some View {
        OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
            StatusDot(tone: task.tone, active: task.isActive)
            Text("\(task.number)")
                .otFont(.caption, weight: .semibold)
                .foregroundStyle(Tokens.Colors.textMuted)
                .monospacedDigit()
            OTVStack(alignment: .leading, spacing: .xxs) {
                Text(task.title).otFont(.body).foregroundStyle(Tokens.Colors.text).lineLimit(1)
                if let excerpt = task.excerpt {
                    Text(excerpt).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
                }
            }
            OTSpacer(minLength: .sm)
            if let category = task.category { SoftPill(text: category, tone: .neutral) }
            Text(task.statusLabel)
                .otFont(.caption, weight: .semibold)
                .foregroundStyle(task.tone.color)
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .background(task.stalled ? Tone.warning.color.opacity(Tokens.Opacity.selection) : .clear)
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }
}

private struct RunRow: View {
    let run: RunRowView

    var body: some View {
        OTHStack(spacing: .sm) {
            StatusDot(tone: run.tone, active: run.isActive)
            OTVStack(alignment: .leading, spacing: .xxs) {
                OTHStack(spacing: .sm) {
                    Text(run.statusLabel)
                        .otFont(.body, weight: .semibold)
                        .foregroundStyle(run.tone.color)
                    Text([run.driver, run.model].compactMap { $0 }.joined(separator: " · "))
                        .otFont(.body).foregroundStyle(Tokens.Colors.text)
                }
                Text(detail).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted).lineLimit(1)
            }
            OTSpacer(minLength: .sm)
            Image(systemName: "chevron.right")
                .otFont(.caption, weight: .semibold)
                .foregroundStyle(Tokens.Colors.textMuted)
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .contentShape(Rectangle())
    }

    private var detail: String {
        var parts: [String] = []
        if let branch = run.branch { parts.append(branch) }
        if let pr = run.prNumber { parts.append("PR #\(pr)") }
        if let reason = run.settledReason { parts.append(reason) }
        parts.append(formatDate(ms: run.createdAtMs))
        return parts.joined(separator: " · ")
    }
}

/// The project and repository pickers, open on the plan detail: choices as rows with a check on the
/// selected one, then save and cancel. Every choice is an intent; the model holds the selection.
private struct ProjectPicker: View {
    let edit: PlanProjectEditView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            SectionHeader(text: "Project")
            Card {
                VStack(spacing: 0) {
                    choice(selected: edit.noProjectSelected) {
                        send(.pickPlanProject(projectId: nil))
                    } label: {
                        Text("No project").otFont(.body).foregroundStyle(Tokens.Colors.text)
                    }
                    ForEach(edit.projects, id: \.project.id) { item in
                        Divider().overlay(Tokens.Colors.border)
                        choice(selected: item.selected) {
                            send(.pickPlanProject(projectId: item.project.id))
                        } label: { ProjectLabel(project: item.project) }
                    }
                }
            }
            Text("Repository").otFont(.headline).foregroundStyle(Tokens.Colors.text)
                .otPadding(.top, .sm)
            Card {
                VStack(spacing: 0) {
                    choice(selected: edit.selectedRepositoryId == nil) {
                        send(.pickPlanRepository(repositoryId: nil))
                    } label: {
                        Text("No repository").otFont(.body).foregroundStyle(Tokens.Colors.text)
                    }
                    ForEach(edit.repositories, id: \.id) { repo in
                        Divider().overlay(Tokens.Colors.border)
                        choice(selected: edit.selectedRepositoryId == repo.id) {
                            send(.pickPlanRepository(repositoryId: repo.id))
                        } label: {
                            OTVStack(alignment: .leading, spacing: .xxs) {
                                Text(repo.name).otFont(.body).foregroundStyle(Tokens.Colors.text)
                                if let url = repo.remoteUrl {
                                    Text(url).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                                }
                            }
                        }
                    }
                }
            }
            if let hint = edit.repositoryHint {
                Text(hint).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            OTHStack(alignment: .top, spacing: .lg) {
                ReasonButton(
                    title: edit.saving ? "Saving…" : "Save", enabled: edit.canSave,
                    reason: edit.saveDisabledReason, prominent: true
                ) { send(.savePlanProject) }
                Button("Cancel") { send(.cancelPlanProject) }
                    .buttonStyle(.bordered).disabled(edit.saving)
            }
        }
    }

    private func choice<Label: View>(
        selected: Bool, action: @escaping () -> Void, @ViewBuilder label: () -> Label
    ) -> some View {
        Button(action: action) {
            HStack {
                label()
                OTSpacer(minLength: .sm)
                Image(systemName: "checkmark")
                    .otFont(.body, weight: .semibold)
                    .foregroundStyle(OTTheme.toneActive)
                    .opacity(selected ? 1 : 0)
            }
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(edit.saving)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// Which agent runs the plan, on which model and effort. The models and efforts are the chosen
/// driver's; a driver that cannot run is disabled with its fix under the choices.
private struct RunConfigSection: View {
    let config: RunConfigView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            SectionHeader(text: "Next run")
            Card {
                VStack(spacing: 0) {
                    row("Agent") { driverMenu }
                    row("Model") {
                        choiceMenu(config.models) { send(.setPlanRunModel(model: $0.isEmpty ? nil : $0)) }
                    }
                    row("Effort", last: true) {
                        choiceMenu(config.efforts) { send(.setPlanRunEffort(effort: $0.isEmpty ? nil : $0)) }
                    }
                }
            }
            if let warning = config.driverWarning {
                Label(warning, systemImage: "exclamationmark.triangle.fill")
                    .otFont(.caption).foregroundStyle(Tokens.Colors.toneDanger)
            } else if !config.canEdit, let reason = config.disabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }

    private func row<Content: View>(
        _ label: String, last: Bool = false, @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(spacing: 0) {
            HStack(alignment: .center) {
                Text(label).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                OTSpacer(minLength: .lg)
                content()
            }
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            if !last { Divider().overlay(Tokens.Colors.border) }
        }
    }

    private var driverMenu: some View {
        let current = config.drivers.first(where: \.selected)
        return Menu {
            ForEach(config.drivers, id: \.id) { driver in
                Button {
                    send(.setPlanRunDriver(driver: driver.id))
                } label: {
                    if driver.selected {
                        Label(driver.name, systemImage: "checkmark")
                    } else {
                        Text(driver.name)
                    }
                }
                .disabled(!driver.canSelect)
            }
            if config.drivers.contains(where: { $0.disabledReason != nil }) {
                Divider()
                ForEach(config.drivers.filter { $0.disabledReason != nil }, id: \.id) { driver in
                    Text(driver.disabledReason ?? "")
                }
            }
        } label: {
            Text(current?.name ?? config.driverId).otFont(.body)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .disabled(!config.canEdit)
    }

    private func choiceMenu(_ choices: [ChoiceView], select: @escaping (String) -> Void) -> some View {
        let current = choices.first(where: \.selected)
        return Menu {
            Picker("", selection: Binding(get: { current?.id ?? "" }, set: select)) {
                ForEach(choices, id: \.id) { Text($0.label).tag($0.id) }
            }
            .pickerStyle(.inline)
        } label: {
            Text(current?.label ?? "Automatic").otFont(.body)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .disabled(!config.canEdit)
    }
}
