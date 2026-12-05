// The Worktrees section of Settings (OT plan 4ae66d2c): the scope bar, then the Creation, Branches and Cleanup
// cards, then the cleanup preview. It decides nothing: every value, label and enabled state comes from
// `WorktreeSettingsView`, and each control sends a `WorktreeInput`.

import SwiftUI

struct WorktreesSettingsSection: View {
    let view: WorktreeSettingsView
    let send: (Intent) -> Void

    private func input(_ input: WorktreeInput) { send(.worktrees(input: input)) }
    private func reset(_ field: WorktreeField) { input(.resetField(field: field)) }
    private func advanced(_ group: WorktreeGroup) -> (Bool) -> Void {
        { _ in input(.toggleAdvanced(group: group)) }
    }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            SettingsScopeBar(prompt: view.scopeLabel, groups: view.scopeGroups) { option in
                input(.scopeChanged(repositoryId: option.repositoryId))
            }
            .disabled(!view.scopeEnabled)
            if let reason = view.disabledReason { muted(reason) }
            if view.busy { muted("Saving…") }
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let message = view.emptyMessage {
                muted(message)
            } else {
                cards
                PreviewBlock(view: view, input: input)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func muted(_ text: String) -> some View {
        Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
    }

    @ViewBuilder private var cards: some View {
        if let commands = view.commands {
            WorktreeCommandsBlock(view: commands, input: input)
        }
        SettingsSectionHeading(view.creationHeading)
        SettingsCard {
            SettingsTextRow(
                view: view.location,
                onCommit: { input(.locationCommitted(text: $0)) }, onReset: { reset(view.location.info.field) })
            if let repositories = view.repositoriesLocation {
                SettingsTextRow(
                    view: repositories,
                    onCommit: { input(.repositoriesLocationCommitted(text: $0)) },
                    onReset: { reset(repositories.info.field) })
            }
            SettingsToggleRow(
                view: view.startFromRemote,
                onToggle: { input(.startFromRemoteToggled(on: $0)) },
                onReset: { reset(view.startFromRemote.info.field) })
            SettingsAdvanced(view: view.creationAdvanced, onToggle: advanced(.creation)) {
                SettingsChoiceRow(
                    view: view.submodules,
                    onSelect: { input(.submodulesChosen(value: $0)) },
                    onReset: { reset(view.submodules.info.field) })
            }
        }
        SettingsSectionHeading(view.branchesHeading)
        SettingsCard {
            SettingsChoiceRow(
                view: view.branchNaming,
                onSelect: { input(.branchNamingChosen(value: $0)) },
                onReset: { reset(view.branchNaming.info.field) })
            SettingsTextRow(
                view: view.branchPrefix,
                onCommit: { input(.branchPrefixCommitted(text: $0)) },
                onReset: { reset(view.branchPrefix.info.field) })
        }
        SettingsSectionHeading(view.cleanupHeading)
        SettingsCard {
            Text(view.cleanupNote)
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .otPadding(.vertical, .md)
                .otPadding(.horizontal, .lg)
            SettingsToggleRow(
                view: view.deleteWithDeleted,
                onToggle: { input(.deleteWithDeletedToggled(on: $0)) },
                onReset: { reset(view.deleteWithDeleted.info.field) })
            SettingsToggleRow(
                view: view.deleteMerged,
                onToggle: { input(.deleteMergedToggled(on: $0)) },
                onReset: { reset(view.deleteMerged.info.field) })
            SettingsInactiveRow(
                view: view.inactive,
                onToggle: { input(.inactiveToggled(on: $0)) },
                onCommitDays: { input(.inactiveDaysCommitted(days: $0)) },
                onReset: { reset(view.inactive.info.field) })
            SettingsAdvanced(view: view.cleanupAdvanced, onToggle: advanced(.cleanup)) {
                SettingsToggleRow(
                    view: view.deleteMergedBranches,
                    onToggle: { input(.deleteMergedBranchesToggled(on: $0)) },
                    onReset: { reset(view.deleteMergedBranches.info.field) })
                SettingsToggleRow(
                    view: view.dryRun,
                    onToggle: { input(.dryRunToggled(on: $0)) },
                    onReset: { reset(view.dryRun.info.field) })
            }
        }
    }
}

/// "Preview cleanup", "Clean up now" and "Reset this scope", their results, then "Recent cleanup".
private struct PreviewBlock: View {
    let view: WorktreeSettingsView
    let input: (WorktreeInput) -> Void

    var body: some View {
        let preview = view.preview
        let cleanNow = view.cleanNow
        OTVStack(alignment: .leading, spacing: .md) {
            OTHStack(spacing: .sm) {
                Button(preview.buttonLabel) { input(.previewCleanup) }
                    .disabled(!preview.canRun)
                    .help(view.disabledReason ?? "")
                Button(cleanNow.buttonLabel) { input(.cleanUpNow) }
                    .disabled(!cleanNow.canRun)
                    .help(view.disabledReason ?? "")
                if view.canResetScope {
                    Button(view.resetScopeLabel) { input(.resetScope) }
                        .disabled(!view.canChange)
                        .help(view.resetScopeDescription)
                }
                if preview.running || cleanNow.running { ProgressView().controlSize(.small) }
                Spacer(minLength: 0)
            }
            if let error = preview.error { Banner(text: error, tone: .danger) }
            if let error = cleanNow.error { Banner(text: error, tone: .danger) }
            if let summary = cleanNow.summary {
                Text(summary).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
            }
            if let summary = preview.summary {
                Text(summary).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
            }
            if !preview.rows.isEmpty {
                SettingsCard {
                    ForEach(Array(preview.rows.enumerated()), id: \.offset) { _, row in
                        PreviewRow(row: row)
                    }
                }
            }
            CleanupLogBlock(log: view.cleanupLog, disabledReason: view.disabledReason, input: input)
            if view.canResetScope {
                Text(view.resetScopeDescription)
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }
}

/// "Recent cleanup": the recorded decisions, newest first, with "Show more".
private struct CleanupLogBlock: View {
    let log: WorktreeCleanupLogView
    let disabledReason: String?
    let input: (WorktreeInput) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            Text(log.heading).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
            if let error = log.error { Banner(text: error, tone: .danger) }
            if log.rows.isEmpty {
                if log.loading {
                    ProgressView().controlSize(.small)
                } else {
                    Text(log.emptyLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
            } else {
                SettingsCard {
                    ForEach(Array(log.rows.enumerated()), id: \.offset) { _, row in
                        CleanupLogRow(row: row)
                    }
                }
            }
            if log.canLoadMore || (log.loading && !log.rows.isEmpty) {
                OTHStack(spacing: .sm) {
                    Button(log.loadMoreLabel) { input(.loadMoreCleanupLog) }
                        .disabled(!log.canLoadMore)
                        .help(disabledReason ?? "")
                    if log.loading { ProgressView().controlSize(.small) }
                    Spacer(minLength: 0)
                }
            }
        }
    }
}

private struct CleanupLogRow: View {
    let row: WorktreeCleanupLogRowView

    var body: some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            OTHStack(alignment: .center, spacing: .lg) {
                OTVStack(alignment: .leading, spacing: .xs) {
                    Text(row.path)
                        .otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
                        .textSelection(.enabled)
                    if let branch = row.branch {
                        Text(branch).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                    Text("\(row.policyLabel): \(row.reason)")
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        .fixedSize(horizontal: false, vertical: true)
                    Text(row.whenLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                OTSpacer(minLength: .md)
                SoftPill(text: row.actionLabel, tone: row.tone)
            }
            .otPadding(.vertical, .md)
            .otPadding(.horizontal, .lg)
        }
    }
}

private struct PreviewRow: View {
    let row: WorktreePreviewRowView

    var body: some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            OTHStack(alignment: .center, spacing: .lg) {
                OTVStack(alignment: .leading, spacing: .xs) {
                    Text(row.path)
                        .otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
                        .textSelection(.enabled)
                    if let branch = row.branch {
                        Text(branch).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                    Text("\(row.policyLabel): \(row.reason)")
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                        .fixedSize(horizontal: false, vertical: true)
                }
                OTSpacer(minLength: .md)
                SoftPill(text: row.actionLabel, tone: row.tone)
            }
            .otPadding(.vertical, .md)
            .otPadding(.horizontal, .lg)
        }
    }
}

/// A repository's own worktree commands from `.openthrottle/worktree.json` (OT plan a2a61f62): the
/// exact text each runs, whether it is approved, and Approve or Revoke. A command never runs until
/// the user approved this text; a file that changed since needs approving again.
private struct WorktreeCommandsBlock: View {
    let view: WorktreeCommandsView
    let input: (WorktreeInput) -> Void

    var body: some View {
        SettingsSectionHeading(view.heading)
        Text(view.description)
            .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
        if let error = view.error { Banner(text: error, tone: .danger) }
        if let message = view.emptyMessage {
            Text(message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
        }
        if !view.rows.isEmpty {
            SettingsCard {
                ForEach(view.rows, id: \.kind) { row in CommandRow(row: row, input: input) }
            }
        }
        ForEach(Array(view.warnings.enumerated()), id: \.offset) { _, warning in
            Text(warning).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

private struct CommandRow: View {
    let row: WorktreeCommandRowView
    let input: (WorktreeInput) -> Void

    var body: some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            OTVStack(alignment: .leading, spacing: .sm) {
                OTHStack(spacing: .sm) {
                    Text(row.label).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                    SoftPill(text: row.statusLabel, tone: row.tone)
                    Spacer(minLength: 0)
                    action
                }
                Text(row.description)
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                ScrollView(.horizontal) {
                    Text(row.command)
                        .otFont(.mono)
                        .foregroundStyle(Tokens.Colors.text)
                        .textSelection(.enabled)
                        .fixedSize()
                        .otPadding(.vertical, .xs)
                        .otPadding(.horizontal, .sm)
                }
                .background(Tokens.Colors.inputBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
                .accessibilityLabel(row.label)
                .accessibilityValue(row.command)
                if !row.canApprove && !row.canRevoke { TouchReasons(reasons: [row.disabledReason]) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .otPadding(.vertical, .md)
            .otPadding(.horizontal, .lg)
        }
    }

    @ViewBuilder private var action: some View {
        if row.approved {
            Button("Revoke") { input(.revokeCommand(kind: row.kind)) }
                .buttonStyle(.bordered)
                .disabled(!row.canRevoke || row.busy)
                .otDisabledHelp(enabled: row.canRevoke, reason: row.disabledReason)
                .accessibilityLabel("Revoke approval of the \(row.label)")
        } else {
            Button("Approve") { input(.approveCommand(kind: row.kind)) }
                .buttonStyle(.borderedProminent).tint(OTTheme.toneActive)
                .disabled(!row.canApprove || row.busy)
                .otDisabledHelp(enabled: row.canApprove, reason: row.disabledReason)
                .accessibilityLabel("Approve the \(row.label)")
        }
    }
}
