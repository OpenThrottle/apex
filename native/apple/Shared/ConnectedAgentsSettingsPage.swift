// Settings → Connected agents (OT plan 01a23a7f): the outside agents that use OpenThrottle through
// `ot-mcp`, a guided setup for adding one, and per agent its tier, last use, expiry, a connection
// test, renew and revoke. It decides nothing: app-core's `AgentClientsSettingsView` carries every
// word and what is enabled, and each control sends an `AgentClientsInput`. The Dioxus page draws
// the same view.

import SwiftUI

struct ConnectedAgentsSettingsPage: View {
    let view: AgentClientsSettingsView
    let send: (Intent) -> Void

    private func input(_ input: AgentClientsInput) { send(.agentClients(input: input)) }

    var body: some View {
        Section {
            Text(view.explanation)
                .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            if let reason = view.unavailable {
                Banner(text: reason, tone: .neutral)
            }
        }
        .id(view.anchor)
        if view.unavailable == nil {
            ConnectAgentSection(setup: view.setup, reason: view.disabledReason, input: input)
            if let issued = view.issued {
                IssuedTokenSection(issued: issued, input: input)
            }
            connected
        }
    }

    private var connected: some View {
        SettingsFormSection("Connected") {
            if let error = view.error { Banner(text: error, tone: .danger) }
            if view.clients.isEmpty {
                Text(view.emptyMessage).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                ForEach(view.clients, id: \.id) { row in
                    AgentClientRow(row: row, reason: view.disabledReason, input: input)
                }
            }
            OTHStack(spacing: .sm) {
                Button(view.refreshing ? "Refreshing…" : "Refresh") { input(.refresh) }
                    .disabled(!view.canRefresh)
                if view.refreshing { ProgressView().controlSize(.small) }
                Spacer(minLength: 0)
            }
            .help(view.disabledReason ?? "")
        }
        .confirmationDialog(
            revoking?.confirmRevoke ?? "",
            isPresented: Binding(
                get: { revoking != nil },
                set: { if !$0 { input(.cancelRevoke) } }
            ),
            titleVisibility: .visible
        ) {
            Button("Revoke", role: .destructive) { input(.confirmRevoke) }
            Button("Cancel", role: .cancel) { input(.cancelRevoke) }
        }
    }

    private var revoking: AgentClientRowView? {
        view.clients.first { $0.confirmRevoke != nil }
    }
}

/// The guide: pick a client, then follow its steps.
private struct ConnectAgentSection: View {
    let setup: AgentSetupView
    let reason: String?
    let input: (AgentClientsInput) -> Void

    var body: some View {
        SettingsFormSection("Connect an agent") {
            Picker("Agent", selection: Binding(
                get: { setup.choices.first(where: \.selected)?.id ?? "" },
                set: { input(.setSetup(id: $0)) }
            )) {
                ForEach(setup.choices, id: \.id) { choice in Text(choice.label).tag(choice.id) }
            }
            .labelsHidden()
            .pickerStyle(.segmented)
            .fixedSize()

            if let unavailable = setup.unavailable {
                Banner(text: unavailable, tone: .neutral)
            }
            if !setup.steps.isEmpty {
                OTVStack(alignment: .leading, spacing: .xs) {
                    ForEach(Array(setup.steps.enumerated()), id: \.offset) { index, step in
                        OTHStack(alignment: .firstTextBaseline, spacing: .xs) {
                            Text("\(index + 1).").monospacedDigit()
                                .foregroundStyle(Tokens.Colors.textMuted)
                            Text(step).fixedSize(horizontal: false, vertical: true)
                        }
                    }
                }
            }
            if !setup.tiers.isEmpty {
                OTVStack(alignment: .leading, spacing: .xs) {
                    Picker("Access", selection: Binding(
                        get: { setup.tiers.first(where: \.selected)?.id ?? "" },
                        set: { input(.setSetupTier(tier: $0)) }
                    )) {
                        ForEach(setup.tiers, id: \.id) { tier in Text(tier.label).tag(tier.id) }
                    }
                    .pickerStyle(.segmented)
                    .fixedSize()
                    if let detail = setup.tiers.first(where: \.selected)?.detail {
                        Text(detail).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
            }
            if setup.showName {
                TextField("Name", text: Binding(
                    get: { setup.name }, set: { input(.setName(text: $0)) }
                ), prompt: Text(setup.namePlaceholder))
            }
            if let command = setup.command {
                CommandLine(command: command) { input(.copyCommand) }
            }
            if setup.showCreate {
                OTHStack(spacing: .sm) {
                    Button(setup.creating ? "Creating…" : "Create token") { input(.create) }
                        .keyboardShortcut(.defaultAction)
                        .disabled(!setup.canCreate)
                    if setup.creating { ProgressView().controlSize(.small) }
                    Spacer(minLength: 0)
                }
                .help(reason ?? "")
            }
        }
    }
}

/// A command to run, selectable, with a Copy button.
private struct CommandLine: View {
    let command: String
    let copy: () -> Void

    var body: some View {
        OTHStack(spacing: .sm) {
            Text(command)
                .otFont(.caption, design: .monospaced)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .otPadding(.sm)
                .background(Tokens.Colors.codeBackground, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            Button("Copy", action: copy)
        }
    }
}

/// A token just made or renewed, shown once.
private struct IssuedTokenSection: View {
    let issued: IssuedTokenView
    let input: (AgentClientsInput) -> Void

    var body: some View {
        SettingsFormSection(issued.title) {
            Text(issued.token)
                .otFont(.caption, design: .monospaced)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
            Text(issued.note)
                .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                .fixedSize(horizontal: false, vertical: true)
            OTHStack(spacing: .sm) {
                Button("Copy token") { input(.copyToken) }.keyboardShortcut(.defaultAction)
                Button("Done") { input(.dismissToken) }
                Spacer(minLength: 0)
            }
        }
    }
}

/// A connected agent: its tier, when it was used and lapses, and what can be done with it.
private struct AgentClientRow: View {
    let row: AgentClientRowView
    let reason: String?
    let input: (AgentClientsInput) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                Text(row.name).otFont(.body, weight: .medium)
                if row.busy { ProgressView().controlSize(.small) }
                Spacer(minLength: 0)
                Picker("Access for \(row.name)", selection: Binding(
                    get: { row.tiers.first(where: \.selected)?.id ?? "" },
                    set: { input(.setTier(id: row.id, tier: $0)) }
                )) {
                    ForEach(row.tiers, id: \.id) { tier in Text(tier.label).tag(tier.id) }
                }
                .labelsHidden()
                .fixedSize()
                .disabled(!row.canChange)
                .help(row.tiers.first(where: \.selected)?.detail ?? "")
            }
            Text(row.detail)
                .otFont(.caption)
                .foregroundStyle(row.expired ? Tokens.Colors.toneWarning : Tokens.Colors.textMuted)
            if let hint = row.hint {
                Text(hint)
                    .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let command = row.hintCommand {
                CommandLine(command: command) { input(.copyHint(id: row.id)) }
            }
            if let test = row.test {
                Banner(text: test.text, tone: test.running ? .active : test.ok ? .success : .warning)
            }
            if let error = row.error { Banner(text: error, tone: .danger) }
            OTHStack(spacing: .sm) {
                if row.test?.running == true {
                    Button("Stop test") { input(.stopTest) }
                } else {
                    Button("Test connection") { input(.test(id: row.id)) }
                        .disabled(!row.canTest)
                }
                if row.canRenew {
                    Button("Renew token") { input(.renew(id: row.id)) }
                }
                Spacer(minLength: 0)
                Button("Revoke", role: .destructive) { input(.revoke(id: row.id)) }
                    .disabled(!row.canChange)
            }
            .help(reason ?? "")
        }
        .otPadding(.vertical, .xs)
    }
}
