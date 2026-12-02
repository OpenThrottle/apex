// The schedule editor: a scrolling form with Cancel and Create/Save in a fixed footer. A sheet on
// the Mac, a full-screen form on iOS. System pickers and menus choose the project, repository,
// workspace and agent; the kind is a segmented control, weekdays are chips. The model validates
// and decides what can be saved; this view only sends what the user typed or picked.

import SwiftUI

struct ScheduleEditorSheet: View {
    let view: ScheduleEditorView
    let send: (Intent) -> Void
    var online = true
    @State private var advancedOpen = false

    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                OTVStack(alignment: .leading, spacing: .lg) {
                    if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                    if !online {
                        Banner(text: "Schedules can only be edited while the daemon is reachable.", tone: .warning)
                    }
                    basics
                    timing
                    destination
                    workspace
                    agent
                    options
                }
                .otPadding(.lg)
                .frame(maxWidth: 640, alignment: .leading)
                .frame(maxWidth: .infinity)
                .disabled(!online || view.saving)
            }
            Divider().overlay(Tokens.Colors.border)
            footer
        }
        .background(Tokens.Colors.surface)
    }

    // MARK: Footer

    private var footer: some View {
        OTHStack(alignment: .top, spacing: .lg) {
            if !view.canSave { Reason(text: view.saveDisabledReason) }
            OTSpacer(minLength: .sm)
            Button("Cancel") { send(.back) }
                .buttonStyle(.bordered)
                .disabled(view.saving)
                .keyboardShortcut(.cancelAction)
            Button(view.saving ? "Saving…" : (view.isNew ? "Create" : "Save")) { send(.saveSchedule) }
                .buttonStyle(.borderedProminent)
                .tint(Tokens.Colors.toneActive)
                .disabled(!view.canSave || !online)
                .keyboardShortcut(.defaultAction)
        }
        .otPadding(.lg)
        .background(Tokens.Colors.surfaceRaised)
    }

    // MARK: Sections

    private var basics: some View {
        OTVStack(alignment: .leading, spacing: .lg) {
            field("Name") {
                ModelTextField(title: "Name", value: view.name) { send(.setScheduleName(name: $0)) }
                FieldError(text: view.nameError)
            }
            field("Prompt") {
                ModelTextField(title: "What should the agent do each time?", value: view.prompt, multiline: true) {
                    send(.setSchedulePrompt(prompt: $0))
                }
                FieldError(text: view.promptError)
            }
        }
    }

    private var destination: some View {
        field("Each run") {
            Picker("Each run", selection: Binding(
                get: { view.destinationChoices.first(where: \.selected)?.destination ?? .newChat },
                set: { send(.setScheduleDestination(destination: $0)) }
            )) {
                ForEach(view.destinationChoices, id: \.destination) { Text($0.label).tag($0.destination) }
            }
            .pickerStyle(.segmented).labelsHidden()
            if let selected = view.destinationChoices.first(where: \.selected) { caption(selected.description) }
            FieldError(text: view.destinationError)
        }
    }

    private var workspace: some View {
        OTVStack(alignment: .leading, spacing: .lg) {
            field("Project") {
                menu(selection: Binding(
                    get: { view.projects.first(where: \.selected)?.project.id ?? "" },
                    set: { send(.setScheduleProject(projectId: $0.isEmpty ? nil : $0)) }
                )) {
                    Text("All projects").tag("")
                    ForEach(view.projects, id: \.project.id) { Text($0.project.name).tag($0.project.id) }
                }
            }
            field("Repository") {
                menu(selection: Binding(
                    get: { view.selectedRepositoryId ?? "" },
                    set: { if !$0.isEmpty { send(.setScheduleRepository(repositoryId: $0)) } }
                )) {
                    if view.selectedRepositoryId == nil { Text("Choose a repository").tag("") }
                    ForEach(view.repositories, id: \.id) { Text($0.name).tag($0.id) }
                }
            }
            if !view.workspaces.isEmpty { field("Workspace") {
                menu(selection: Binding(
                    get: { view.workspaces.first(where: \.selected)?.checkoutId ?? Self.newWorktree },
                    set: { send(.setScheduleWorkspace(checkoutId: $0 == Self.newWorktree ? nil : $0)) }
                )) {
                    ForEach(view.workspaces, id: \.checkoutId) { choice in
                        Text(choice.label).tag(choice.checkoutId ?? Self.newWorktree)
                            .disabled(!choice.canSelect)
                    }
                }
                if let selected = view.workspaces.first(where: \.selected) { caption(selected.detail) }
                ForEach(view.workspaces.filter { !$0.canSelect }, id: \.checkoutId) { choice in
                    if let reason = choice.disabledReason { caption("\(choice.label): \(reason)") }
                }
                FieldError(text: view.workspaceError)
            } }
            if view.showBaseBranch {
                field("Base branch") {
                    ModelTextField(title: "Base branch", value: view.baseBranch, prompt: view.baseBranchPlaceholder) {
                        send(.setScheduleBaseBranch(branch: $0))
                    }
                    FieldError(text: view.baseBranchError)
                }
            }
        }
    }

    private static let newWorktree = "\u{0}new-worktree"

    private var agent: some View {
        OTVStack(alignment: .leading, spacing: .lg) {
            OTHStack(alignment: .top, spacing: .md) {
                field("Agent") {
                    menu(selection: choiceBinding(view.drivers) { send(.setScheduleDriver(driver: $0)) }) {
                        ForEach(view.drivers, id: \.id) { Text($0.label).tag($0.id) }
                    }
                    FieldError(text: view.driverError)
                }
                field("Model") {
                    menu(selection: choiceBinding(view.models) { send(.setScheduleModel(model: $0)) }) {
                        ForEach(view.models, id: \.id) { Text($0.label).tag($0.id) }
                    }
                    FieldError(text: view.modelError)
                }
                field("Effort") {
                    menu(selection: choiceBinding(view.efforts) { send(.setScheduleEffort(effort: $0)) }) {
                        ForEach(view.efforts, id: \.id) { Text($0.label).tag($0.id) }
                    }
                    FieldError(text: view.effortError)
                }
            }
            field("Access") {
                menu(selection: Binding(
                    get: { view.accessModes.first(where: \.selected)?.access ?? .supervised },
                    set: { send(.setScheduleAccess(access: $0)) }
                )) {
                    ForEach(view.accessModes, id: \.access) {
                        Text($0.label).tag($0.access).disabled(!$0.canSelect)
                    }
                }
                if let selected = view.accessModes.first(where: \.selected) { caption(selected.description) }
                ForEach(view.accessModes.filter { !$0.canSelect }, id: \.access) { mode in
                    if let reason = mode.disabledReason { caption("\(mode.label): \(reason)") }
                }
                if let warning = view.accessWarning {
                    Text(warning).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                }
                FieldError(text: view.accessError)
            }
            if view.allowedCommandsSupported {
                field("Allowed commands") {
                    ModelTextField(
                        title: "pnpm run social:x-post *", value: view.allowedCommands, multiline: true
                    ) { send(.setScheduleAllowedCommands(text: $0)) }
                    caption(view.allowedCommandsDescription)
                    FieldError(text: view.allowedCommandsError)
                }
            }
        }
    }

    private var timing: some View {
        OTVStack(alignment: .leading, spacing: .lg) {
            field("Schedule") {
                Picker("Schedule", selection: Binding(
                    get: { view.kind }, set: { send(.setScheduleKind(kind: $0)) }
                )) {
                    ForEach(view.kinds, id: \.kind) { Text($0.label).tag($0.kind) }
                }
                .pickerStyle(.segmented).labelsHidden()
            }
            switch view.kind {
            case .atTime:
                field("Time") {
                    DatePicker("Time", selection: Binding(
                        get: { ScheduleClock.time(from: view.time) },
                        set: { let value = ScheduleClock.string(time: $0); if value != view.time { send(.setScheduleTime(time: value)) } }
                    ), displayedComponents: .hourAndMinute).labelsHidden().fixedSize()
                }
                field("Days") {
                    OTHStack(spacing: .sm) {
                        ForEach(view.weekdays, id: \.weekday) { chip in
                            Button { send(.toggleScheduleWeekday(weekday: chip.weekday)) } label: {
                                Text(chip.label)
                                    .otFont(.caption, weight: .semibold)
                                    .foregroundStyle(chip.selected ? Color.white : Tokens.Colors.text)
                                    .otPadding(.vertical, .xs)
                                    .otPadding(.horizontal, .md)
                                    .background(
                                        chip.selected ? Tokens.Colors.toneActive : Tokens.Colors.surfaceRaised,
                                        in: Capsule()
                                    )
                                    .overlay(Capsule().stroke(chip.selected ? Color.clear : Tokens.Colors.border))
                            }
                            .buttonStyle(.plain)
                            .accessibilityAddTraits(chip.selected ? .isSelected : [])
                        }
                    }
                }
            case .once:
                field("Date and time") {
                    OTHStack(spacing: .md) {
                        DatePicker("Date", selection: Binding(
                            get: { ScheduleClock.date(from: view.onceDate) },
                            set: { let value = ScheduleClock.string(date: $0); if value != view.onceDate { send(.setScheduleOnceDate(date: value)) } }
                        ), displayedComponents: .date).labelsHidden().fixedSize()
                        DatePicker("Time", selection: Binding(
                            get: { ScheduleClock.time(from: view.onceTime) },
                            set: { let value = ScheduleClock.string(time: $0); if value != view.onceTime { send(.setScheduleOnceTime(time: value)) } }
                        ), displayedComponents: .hourAndMinute).labelsHidden().fixedSize()
                    }
                }
            case .interval:
                field("Every") {
                    OTHStack(spacing: .md) {
                        ModelTextField(title: "Every", value: view.every) { send(.setScheduleInterval(every: $0)) }
                            .frame(maxWidth: 100)
                        Picker("Unit", selection: Binding(
                            get: { view.unitChoices.first(where: \.selected)?.unit ?? .minutes },
                            set: { send(.setScheduleIntervalUnit(unit: $0)) }
                        )) {
                            ForEach(view.unitChoices, id: \.unit) { Text($0.label).tag($0.unit) }
                        }
                        .pickerStyle(.menu).labelsHidden().fixedSize()
                    }
                }
            case .cron:
                EmptyView() // Its expression is in Advanced, below the preview.
            }
            FieldError(text: view.specError)
            field("Time zone") {
                menu(selection: Binding(
                    get: { view.timezone }, set: { send(.setScheduleTimezone(timezone: $0)) }
                )) {
                    ForEach(ScheduleClock.zones(including: view.timezone), id: \.self) { Text($0).tag($0) }
                }
                FieldError(text: view.timezoneError)
            }
            // The preview comes before Advanced, so it stays above the fold of the sheet.
            preview
            advanced
        }
    }

    /// The cron kind, for patterns the three above cannot say: open whenever it is in use.
    private var advanced: some View {
        DisclosureGroup("Advanced", isExpanded: Binding(
            get: { advancedOpen || view.kind == .cron }, set: { advancedOpen = $0 }
        )) {
            OTVStack(alignment: .leading, spacing: .sm) {
                Toggle("Use a cron expression", isOn: Binding(
                    get: { view.kind == .cron },
                    set: { send(.setScheduleKind(kind: $0 ? .cron : .atTime)) }
                ))
                .toggleStyle(.switch).otFont(.body)
                if view.kind == .cron {
                    ModelTextField(title: "Cron expression", value: view.cron, prompt: "0 9 * * 1-5") { send(.setScheduleCron(expression: $0)) }
                    caption(view.cronHint)
                }
                if view.keepApplies {
                    field("Worktrees kept") {
                        ModelTextField(title: "Worktrees kept", value: view.keepWorktrees) {
                            send(.setScheduleKeepWorktrees(text: $0))
                        }
                        .frame(maxWidth: 100)
                        caption(view.keepDescription)
                        FieldError(text: view.keepWorktreesError)
                    }
                    field("Remove after (days)") {
                        ModelTextField(title: "Never", value: view.keepDays) {
                            send(.setScheduleKeepDays(text: $0))
                        }
                        .frame(maxWidth: 100)
                        caption(view.keepDaysDescription)
                        FieldError(text: view.keepDaysError)
                    }
                }
            }
            .otPadding(.top, .sm)
        }
        .otFont(.body)
    }

    private var preview: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                Text("Next runs").otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
                if view.previewLoading { ProgressView().controlSize(.mini) }
            }
            if let description = view.previewDescription {
                Text(description).otFont(.body).foregroundStyle(Tokens.Colors.text)
            }
            ForEach(Array(view.preview.enumerated()), id: \.offset) { _, fire in
                OTHStack(spacing: .sm) {
                    Text(ScheduleClock.format(ms: fire.atMs, zone: view.timezone))
                        .otFont(.body).foregroundStyle(Tokens.Colors.text)
                    Text(fire.relativeLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            }
        }
        .otPadding(.md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border))
    }

    private var options: some View {
        OTVStack(alignment: .leading, spacing: .lg) {
            field("If a run is missed") {
                Picker("If a run is missed", selection: Binding(
                    get: { view.misfireChoices.first(where: \.selected)?.policy ?? .runOnce },
                    set: { send(.setScheduleMisfire(policy: $0)) }
                )) {
                    ForEach(view.misfireChoices, id: \.policy) { Text($0.label).tag($0.policy) }
                }
                .pickerStyle(.segmented).labelsHidden()
                if let selected = view.misfireChoices.first(where: \.selected) { caption(selected.description) }
            }
            field("Timeout (minutes)") {
                ModelTextField(title: "Timeout", value: view.timeout) { send(.setScheduleTimeout(minutes: $0)) }
                    .frame(maxWidth: 100)
                FieldError(text: view.timeoutError)
            }
            Toggle("Notify when a run completes", isOn: Binding(
                get: { view.notifyOnSuccess },
                set: { send(.setScheduleNotifyOnSuccess(enabled: $0)) }
            ))
            .toggleStyle(.switch).otFont(.body)
            caption(view.notifyOnSuccessDescription)
            Toggle("Enabled", isOn: Binding(
                get: { view.enabled }, set: { send(.setScheduleDraftEnabled(enabled: $0)) }
            ))
            .toggleStyle(.switch).otFont(.body)
            .disabled(view.enabledLockedReason != nil)
            if let reason = view.enabledLockedReason { caption(reason) }
            caption(view.runsOn)
        }
    }

    // MARK: Helpers

    private func field<Content: View>(_ label: String, @ViewBuilder content: () -> Content) -> some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(label).otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
            content()
        }
        .otFont(.body)
    }

    private func menu<Selection: Hashable, Content: View>(
        selection: Binding<Selection>, @ViewBuilder content: () -> Content
    ) -> some View {
        Picker("", selection: selection, content: content)
            .pickerStyle(.menu).labelsHidden()
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func caption(_ text: String) -> some View {
        Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
    }

    private func choiceBinding(_ choices: [ChoiceView], set: @escaping (String) -> Void) -> Binding<String> {
        Binding(get: { choices.first(where: \.selected)?.id ?? "" }, set: { if !$0.isEmpty { set($0) } })
    }
}

/// A text field that edits locally and sends each change to the model; it follows the model when
/// the value changes from elsewhere (a reset, a loaded schedule).
private struct ModelTextField: View {
    let title: String
    let value: String
    var prompt: String?
    var multiline = false
    let onChange: (String) -> Void
    @State private var text: String

    init(title: String, value: String, prompt: String? = nil, multiline: Bool = false,
         onChange: @escaping (String) -> Void) {
        self.title = title
        self.value = value
        self.prompt = prompt
        self.multiline = multiline
        self.onChange = onChange
        _text = State(initialValue: value)
    }

    var body: some View {
        Group {
            if multiline {
                TextField(title, text: $text, axis: .vertical).lineLimit(4...10)
            } else {
                TextField(title, text: $text, prompt: prompt.map { Text($0) })
            }
        }
        .textFieldStyle(.roundedBorder)
        .onChange(of: text) { _, new in if new != value { onChange(new) } }
        .onChange(of: value) { _, new in if new != text { text = new } }
    }
}

/// The edge between the model's strings ("09:00", "2026-12-03") and the system date pickers. The
/// pickers only ever show and return the civil fields, so the device zone never shifts them.
enum ScheduleClock {
    static func time(from string: String) -> Date {
        let parts = string.split(separator: ":").compactMap { Int($0) }
        let hour = parts.count > 0 ? parts[0] : 9
        let minute = parts.count > 1 ? parts[1] : 0
        return Calendar.current.date(bySettingHour: hour, minute: minute, second: 0, of: .now) ?? .now
    }

    static func string(time date: Date) -> String {
        let c = Calendar.current.dateComponents([.hour, .minute], from: date)
        return String(format: "%02d:%02d", c.hour ?? 0, c.minute ?? 0)
    }

    static func date(from string: String) -> Date {
        let parts = string.split(separator: "-").compactMap { Int($0) }
        guard parts.count == 3 else { return .now }
        return Calendar.current.date(from: DateComponents(year: parts[0], month: parts[1], day: parts[2], hour: 12))
            ?? .now
    }

    static func string(date: Date) -> String {
        let c = Calendar.current.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", c.year ?? 1970, c.month ?? 1, c.day ?? 1)
    }

    /// A fire time as the system formats it, in the schedule's own zone.
    static func format(ms: Int64, zone: String) -> String {
        var style = Date.FormatStyle(date: .abbreviated, time: .shortened)
        if let tz = TimeZone(identifier: zone) { style.timeZone = tz }
        return Date(timeIntervalSince1970: TimeInterval(ms) / 1000).formatted(style)
    }

    static func zones(including current: String) -> [String] {
        let all = TimeZone.knownTimeZoneIdentifiers
        return all.contains(current) || current.isEmpty ? all : [current] + all
    }
}
