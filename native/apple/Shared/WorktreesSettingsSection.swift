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
        // Outside the Form's rows: the cards draw their own surface, so they sit in a plain section
        // with no row chrome.
        OTVStack(alignment: .leading, spacing: .md) {
            SettingsSectionHeading(view.title)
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
            .otPadding(.vertical, .xs)
            .frame(maxWidth: .infinity, alignment: .leading)
            .listRowBackground(Color.clear)
            .listRowInsets(EdgeInsets())
    }

    private func muted(_ text: String) -> some View {
        Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
    }

    @ViewBuilder private var cards: some View {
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

/// "Preview cleanup" and "Reset this scope", then the preview summary and its rows.
private struct PreviewBlock: View {
    let view: WorktreeSettingsView
    let input: (WorktreeInput) -> Void

    var body: some View {
        let preview = view.preview
        OTVStack(alignment: .leading, spacing: .md) {
            OTHStack(spacing: .sm) {
                Button(preview.buttonLabel) { input(.previewCleanup) }
                    .disabled(!preview.canRun)
                    .help(view.disabledReason ?? "")
                if view.canResetScope {
                    Button(view.resetScopeLabel) { input(.resetScope) }
                        .disabled(!view.canChange)
                        .help(view.resetScopeDescription)
                }
                if preview.running { ProgressView().controlSize(.small) }
                Spacer(minLength: 0)
            }
            if let error = preview.error { Banner(text: error, tone: .danger) }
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
            if view.canResetScope {
                Text(view.resetScopeDescription)
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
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
