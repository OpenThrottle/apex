// Which repositories a thread works in (OT plan a2a61f62): the new chat's worktree picker beside the
// composer's targets, a running thread's repository chips with the add-repositories sheet, and the
// prompt that offers a repository's unapproved worktree command. The models decide the labels, the
// primary and what is allowed; these views draw them and send intents.

import SwiftUI

/// The composer's worktree button and its popover: tick the repositories, make one the primary.
struct WorktreePickerButton: View {
    let picker: WorktreePickerView
    let send: (Intent) -> Void
    /// `OT_APP_CHANGES=open` opens the popover at launch, as the Dioxus app does (screenshots).
    @State private var open = ProcessInfo.processInfo.environment["OT_APP_CHANGES"] == "open"

    var body: some View {
        if picker.visible {
            Button { open.toggle() } label: {
                OTHStack(spacing: .xs) {
                    Label(picker.summary, systemImage: "arrow.triangle.branch")
                        .lineLimit(1)
                    Image(systemName: "chevron.up.chevron.down")
                        .otFont(.caption, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .accessibilityHidden(true)
                }
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.text)
            }
            .buttonStyle(.plain)
            .disabled(!picker.canEdit)
            .help(picker.canEdit ? "Repositories the new worktree is made of" : picker.disabledReason ?? "")
            .popover(isPresented: $open, arrowEdge: .top) {
                WorktreePickerPopover(picker: picker, send: send)
            }
        }
    }
}

private struct WorktreePickerPopover: View {
    let picker: WorktreePickerView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            Text("Worktree").otFont(.headline)
            Text("The first repository is where the agent starts.")
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
            ScrollView {
                OTLazyVStack(alignment: .leading, spacing: .xs) {
                    ForEach(picker.options, id: \.id) { option in row(option) }
                    if picker.options.isEmpty {
                        Text("No repositories to choose from.")
                            .otFont(.caption)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .otPadding(.sm)
                    }
                }
            }
            .frame(maxHeight: 360)
        }
        .otPadding(.md)
        .frame(width: 400)
    }

    private func row(_ option: WorktreeRepositoryView) -> some View {
        OTHStack(alignment: .top, spacing: .sm) {
            Toggle(isOn: Binding(
                get: { option.selected },
                set: { _ in send(.toggleWorktreeRepository(repositoryId: option.id)) }
            )) {
                RepositoryChoiceLabel(
                    name: option.name, inProject: option.inProject, remote: option.remoteLabel)
            }
            OTSpacer(minLength: .sm)
            if let role = option.roleLabel {
                if option.isPrimary {
                    Pill(text: role, tone: .active)
                } else {
                    SoftPill(text: role, tone: .neutral)
                }
            }
            if option.selected, !option.isPrimary {
                Button("Make primary") { send(.setWorktreePrimary(repositoryId: option.id)) }
                    .buttonStyle(.borderless)
                    .otFont(.caption)
            }
        }
        .otPadding(.vertical, points: 3)
        .otPadding(.horizontal, .sm)
    }
}

/// A repository's name with its "In project" tag and remote, as a toggle's label.
private struct RepositoryChoiceLabel: View {
    let name: String
    let inProject: Bool
    let remote: String?

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            OTHStack(spacing: .sm) {
                Text(name).otFont(.body).lineLimit(1)
                if inProject { SoftPill(text: "In project", tone: .neutral) }
            }
            if let remote {
                Text(remote)
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
        }
    }
}

// MARK: - A running thread's repositories

/// The thread's repositories in the strip under the toolbar: chips (with their branch) for the ones
/// in it, queued ones marked "applies next turn", and the add button that opens the picker sheet.
/// The sheet itself is `threadRepositoryPicker`, always present: the toolbar's more menu opens it
/// while the strip is hidden.
struct ThreadRepositoriesBar: View {
    let view: ThreadRepositoriesView
    let send: (Intent) -> Void
    private let scale = OTScale()

    private func input(_ input: ThreadRepositoriesInput) { send(.threadRepositories(input: input)) }

    var body: some View {
        if view.visible {
            OTVStack(alignment: .leading, spacing: .xs) {
                WrapLayout(spacing: scale(.sm)) {
                    Text("Works in")
                        .otFont(.caption, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.textMuted)
                    ForEach(view.inThread, id: \.repositoryId) { chip in
                        RepositoryChip(chip: chip, remove: {})
                    }
                    ForEach(view.pending, id: \.repositoryId) { chip in
                        RepositoryChip(chip: chip) {
                            input(.removePending(repositoryId: chip.repositoryId))
                        }
                    }
                    Button(view.addLabel) { input(.openPicker) }
                        .buttonStyle(.bordered)
                        .disabled(!view.canAdd)
                        .otDisabledHelp(enabled: view.canAdd, reason: view.addDisabledReason)
                }
                if let note = view.pendingNote {
                    Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                if !view.canAdd { TouchReasons(reasons: [view.addDisabledReason]) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .otPadding(.horizontal, .md)
            .otPadding(.top, .sm)
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Thread repositories")
        }
    }
}

extension View {
    /// The add-repositories sheet, whenever app-core has it open.
    func threadRepositoryPicker(
        _ view: ThreadRepositoriesView, send: @escaping (Intent) -> Void
    ) -> some View {
        sheet(isPresented: Binding(
            get: { view.picker != nil },
            set: { if !$0 && view.picker != nil { send(.threadRepositories(input: .closePicker)) } }
        )) {
            if let picker = view.picker {
                RepositoryPickerSheet(picker: picker) { send(.threadRepositories(input: $0)) }
            }
        }
    }
}

/// A repository of the thread: muted while it is in the thread, accented while it is queued.
private struct RepositoryChip: View {
    let chip: ThreadRepositoryChipView
    let remove: () -> Void

    private var tint: Color { chip.pending ? Tokens.Colors.toneActive : Tokens.Colors.textMuted }

    var body: some View {
        OTHStack(spacing: .xs) {
            Image(systemName: "arrow.triangle.branch").otFont(.caption)
            Text(chip.name).otFont(.caption).lineLimit(1).truncationMode(.tail)
            if let branch = chip.branch {
                Text(branch).otFont(.caption, design: .monospaced).lineLimit(1).truncationMode(.middle)
            }
            if let status = chip.statusLabel {
                Text(status).otFont(.caption)
            }
            if chip.pending {
                Button(action: remove) {
                    Image(systemName: "xmark").font(.caption2)
                }
                .buttonStyle(.plain)
                .disabled(!chip.canRemove || chip.removing)
                .otDisabledHelp(enabled: chip.canRemove, reason: chip.removeDisabledReason)
                .accessibilityLabel("Remove \(chip.name) from the next turn")
            }
        }
        .foregroundStyle(tint)
        .otPadding(.vertical, .xs)
        .otPadding(.horizontal, .sm)
        .background(tint.opacity(chip.pending ? 0.14 : 0.08), in: Capsule())
    }
}

/// The add-repositories sheet: tick repositories, optionally name the base, confirm.
private struct RepositoryPickerSheet: View {
    let picker: ThreadRepositoryPickerView
    let input: (ThreadRepositoriesInput) -> Void

    var body: some View {
        RepoSheet(title: "Add repositories") {
            if let message = picker.emptyMessage {
                Text(message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            ForEach(picker.options, id: \.id) { option in
                Toggle(isOn: Binding(
                    get: { option.selected },
                    set: { _ in input(.toggle(repositoryId: option.id)) }
                )) {
                    RepositoryChoiceLabel(
                        name: option.name, inProject: option.inProject, remote: option.remoteLabel)
                }
            }
            OTVStack(alignment: .leading, spacing: .xs) {
                Text("Base branch").otFont(.caption, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.text)
                TextField(picker.basePlaceholder, text: Binding(
                    get: { picker.base }, set: { input(.setBase(base: $0)) }
                ))
                .otField()
                .autocorrectionDisabled()
                #if os(iOS)
                .textInputAutocapitalization(.never)
                #endif
            }
        } footer: {
            if picker.working {
                ProgressView().controlSize(.small)
                Text("Working…").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            Spacer(minLength: 0)
            Button("Cancel") { input(.closePicker) }
                .buttonStyle(.bordered)
                .keyboardShortcut(.cancelAction)
            Button(picker.confirmLabel) { input(.confirm) }
                .buttonStyle(.borderedProminent).tint(OTTheme.toneActive)
                .disabled(!picker.canConfirm)
                .otDisabledHelp(enabled: picker.canConfirm, reason: picker.confirmDisabledReason)
            #if os(iOS)
            if !picker.canConfirm, let reason = picker.confirmDisabledReason {
                Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
            #endif
        }
    }
}

// MARK: - Worktree command approval

/// Worktree create commands waiting for approval: what the daemon said, a button into Settings to
/// review the exact text, and Not now.
struct WorktreePromptsStrip: View {
    let prompts: [WorktreePromptView]
    let send: (Intent) -> Void

    var body: some View {
        ForEach(prompts, id: \.repositoryId) { prompt in
            OTVStack(alignment: .leading, spacing: .sm) {
                Text(prompt.repositoryName).otFont(.body, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.text)
                Text(prompt.message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                OTHStack(spacing: .sm) {
                    Button(prompt.actionLabel) {
                        send(.openWorktreeApproval(repositoryId: prompt.repositoryId))
                    }
                    .buttonStyle(.borderedProminent).tint(OTTheme.toneActive)
                    Button(prompt.dismissLabel) {
                        send(.dismissWorktreePrompt(repositoryId: prompt.repositoryId))
                    }
                    .buttonStyle(.bordered)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .otPadding(.md)
            .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.toneWarning))
            .otPadding(.horizontal, .md)
            .otPadding(.top, .sm)
            .accessibilityElement(children: .contain)
        }
    }
}
