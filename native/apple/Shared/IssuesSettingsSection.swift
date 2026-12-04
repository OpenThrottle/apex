// The Issues section of Settings (OT plan 01a2344c): the scope bar, then the tracker choice and, for
// Linear or Jira, the login and the team or project. It decides nothing: every value, label and
// enabled state comes from `IssueSettingsView`, and each control sends an `IssueSettingsInput`. On a
// phone (`readOnly`) it draws a plain list of the same information, as Source control does.

import SwiftUI

struct IssuesSettingsSection: View {
    let view: IssueSettingsView
    let send: (Intent) -> Void

    private func input(_ input: IssueSettingsInput) { send(.issueSettings(input: input)) }
    private func reset(_ info: SourceControlRowInfo) -> () -> Void { { input(.reset(key: info.key)) } }

    /// Every write control follows this.
    private var locked: Bool { view.readOnly || !view.canChange }

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            SettingsScopeBar(prompt: view.scopeLabel, groups: view.scopeGroups) { option in
                input(.scopeChanged(repositoryId: option.repositoryId))
            }
            .disabled(!view.scopeEnabled)
            if let reason = view.disabledReason { muted(reason) }
            if let error = view.error { Banner(text: error, tone: .danger) }
            if let message = view.emptyMessage {
                muted(message)
            } else if view.readOnly {
                IssuesReadOnlyList(view: view)
            } else {
                cards
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func muted(_ text: String) -> some View {
        Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
    }

    @ViewBuilder private var cards: some View {
        OTHStack(spacing: .sm) {
            SettingsSectionHeading(view.trackerHeading)
            if view.busy { ProgressView().controlSize(.small) }
            Button(view.refreshLabel) { input(.refresh) }
                .disabled(!view.canRefresh)
        }
        SettingsCard {
            SourceControlRow(info: view.tracker.info, locked: locked, onReset: reset(view.tracker.info)) {
                Picker(
                    view.tracker.info.label,
                    selection: Binding(
                        get: { view.tracker.selected },
                        set: { input(.trackerChosen(tracker: $0)) })
                ) {
                    ForEach(view.tracker.options, id: \.id) { Text($0.label).tag($0.id) }
                }
                .labelsHidden().pickerStyle(.menu).fixedSize()
            }
        }
        if let selected = view.tracker.options.first(where: { $0.selected }) {
            muted(selected.detail)
        }
        status
        if let linear = view.linear { linearCards(linear) }
        if let jira = view.jira { jiraCards(jira) }
    }

    @ViewBuilder private var status: some View {
        if view.resolvedLabel != nil || view.statusReason != nil {
            OTHStack(alignment: .top, spacing: .sm) {
                StatusDot(tone: view.statusTone)
                    .otPadding(.top, .xs)
                OTVStack(alignment: .leading, spacing: .xxs) {
                    if let resolved = view.resolvedLabel {
                        Text(resolved).otFont(.body).foregroundStyle(Tokens.Colors.text)
                    }
                    if let reason = view.statusReason {
                        Text(reason).otFont(.caption).foregroundStyle(view.statusTone.color)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
        }
    }

    // MARK: Linear

    @ViewBuilder private func linearCards(_ linear: LinearSettingsView) -> some View {
        SettingsSectionHeading(linear.heading)
        IssueCredentialCard(view: linear.apiKey, locked: locked) { credential in
            input(.credentialSubmitted(tracker: linear.apiKey.tracker, credential: credential))
        } onClear: {
            input(.credentialCleared(tracker: linear.apiKey.tracker))
        }
        SettingsCard {
            IssuePickerRow(view: linear.team, locked: locked, onReset: reset(linear.team.info)) {
                input(.linearTeamChosen(team: $0))
            }
        }
    }

    // MARK: Jira

    @ViewBuilder private func jiraCards(_ jira: JiraSettingsView) -> some View {
        SettingsSectionHeading(jira.heading)
        SettingsCard {
            SourceControlTextRow(
                view: jira.site, locked: locked,
                onCommit: { input(.jiraSiteCommitted(text: $0)) }, onReset: reset(jira.site.info))
        }
        if let login = jira.login {
            IssueCredentialCard(view: login, locked: locked) { credential in
                input(.credentialSubmitted(tracker: login.tracker, credential: credential))
            } onClear: {
                input(.credentialCleared(tracker: login.tracker))
            }
        } else if let note = jira.loginNote {
            muted(note)
        }
        SettingsCard {
            IssuePickerRow(view: jira.project, locked: locked, onReset: reset(jira.project.info)) {
                input(.jiraProjectChosen(project: $0))
            }
        }
    }
}

// MARK: - Rows

/// The Linear team or Jira project: the options, or why there are none.
private struct IssuePickerRow: View {
    let view: IssuePickerView
    let locked: Bool
    var onReset: () -> Void
    let onChoose: (String?) -> Void

    var body: some View {
        SourceControlRow(info: view.info, locked: locked, onReset: onReset) {
            if let reason = view.reason {
                Text(reason).otFont(.caption).foregroundStyle(Tone.warning.color)
                    .multilineTextAlignment(.trailing)
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                OTHStack(spacing: .sm) {
                    if view.loading { ProgressView().controlSize(.small) }
                    Picker(
                        view.info.label,
                        selection: Binding(
                            get: { view.selected ?? "" },
                            set: { onChoose($0.isEmpty ? nil : $0) })
                    ) {
                        Text(view.noneLabel).tag("")
                        ForEach(view.options, id: \.id) { Text($0.label).tag($0.id) }
                    }
                    .labelsHidden().pickerStyle(.menu).fixedSize()
                }
            }
        }
    }
}

/// A tracker login: the saved one's masked hint, the fields to replace it, Save and Remove. The
/// secret lives only in this field and is cleared once sent.
private struct IssueCredentialCard: View {
    let view: IssueCredentialView
    let locked: Bool
    let onSubmit: (IssueCredentialInput) -> Void
    let onClear: () -> Void

    @State private var username = ""
    @State private var secret = ""

    private var canSave: Bool {
        !secret.isEmpty && (view.usernameLabel == nil || !username.isEmpty)
    }

    var body: some View {
        Card {
            OTVStack(alignment: .leading, spacing: .sm) {
                OTHStack(spacing: .sm) {
                    Text(view.title).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
                    SoftPill(text: view.statusLabel, tone: view.statusTone)
                    if view.busy { ProgressView().controlSize(.small) }
                }
                Text(view.help).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
                if view.isSet {
                    if let account = view.username {
                        Text(account).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                    if let hint = view.hint {
                        Text(hint).otFont(.caption, design: .monospaced)
                            .foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                if let label = view.usernameLabel {
                    TextField(label, text: $username)
                        .otField().frame(maxWidth: 320)
                        #if os(iOS)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        #endif
                }
                SecureField(view.secretLabel, text: $secret, prompt: Text(view.secretPlaceholder))
                    .otField().frame(maxWidth: 320)
                OTHStack(spacing: .sm) {
                    Button(view.saveLabel) {
                        onSubmit(IssueCredentialInput(username: username, secret: secret))
                        secret = ""
                    }
                    .disabled(!canSave)
                    Button(view.clearLabel, role: .destructive, action: onClear)
                        .disabled(!view.canClear)
                }
                FieldError(text: view.error)
            }
            .otPadding(.md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .disabled(locked || !view.canEdit)
        }
        .onAppear { username = view.username ?? "" }
        .onChange(of: view.username) { _, new in
            if username.isEmpty { username = new ?? "" }
        }
    }
}

// MARK: - Read-only (phone)

/// The same information as plain rows: no pickers, fields or buttons.
private struct IssuesReadOnlyList: View {
    let view: IssueSettingsView

    var body: some View {
        OTVStack(alignment: .leading, spacing: .md) {
            SettingsSectionHeading(view.trackerHeading)
            SettingsCard {
                line(
                    view.tracker.info.label,
                    view.tracker.options.first { $0.selected }?.label ?? view.tracker.selected)
                if let resolved = view.resolvedLabel { line(resolved, view.statusReason ?? "") }
                else if let reason = view.statusReason { line(reason, "") }
            }
            if let linear = view.linear {
                SettingsSectionHeading(linear.heading)
                SettingsCard {
                    line(linear.apiKey.title, credential(linear.apiKey))
                    line(linear.team.info.label, picked(linear.team))
                }
            }
            if let jira = view.jira {
                SettingsSectionHeading(jira.heading)
                SettingsCard {
                    line(
                        jira.site.info.label,
                        jira.site.value.isEmpty ? jira.site.placeholder : jira.site.value)
                    if let login = jira.login {
                        line(login.title, credential(login))
                    } else if let note = jira.loginNote {
                        line(note, "")
                    }
                    line(jira.project.info.label, picked(jira.project))
                }
            }
        }
    }

    private func credential(_ view: IssueCredentialView) -> String {
        [view.statusLabel, view.isSet ? view.hint : nil].compactMap { $0 }.joined(separator: " · ")
    }

    private func picked(_ view: IssuePickerView) -> String {
        if let reason = view.reason { return reason }
        return view.options.first { $0.id == view.selected }?.label ?? view.selected ?? view.noneLabel
    }

    private func line(_ title: String, _ value: String) -> some View {
        VStack(spacing: 0) {
            Divider().overlay(Tokens.Colors.border)
            OTHStack(alignment: .top, spacing: .lg) {
                Text(title).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
                OTSpacer(minLength: .md)
                Text(value).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .multilineTextAlignment(.trailing)
            }
            .otPadding(.vertical, .md).otPadding(.horizontal, .lg)
        }
    }
}
