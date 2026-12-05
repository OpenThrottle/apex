// Search: a native search field sends setQuery per edit and submitQuery on return; hits come
// back grouped by source, and a hit with a plan opens it.

import SwiftUI

struct SearchScreen: View {
    let view: SearchView
    let send: (Intent) -> Void
    @State private var text: String

    init(view: SearchView, send: @escaping (Intent) -> Void) {
        self.view = view
        self.send = send
        _text = State(initialValue: view.query)
    }

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                if !view.canSearch, let reason = view.offlineReason {
                    Text(reason).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                }
                if let notice = view.lexicalNotice {
                    Label(notice, systemImage: "info.circle")
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
                if let model = view.modelDownload {
                    ModelDownloadNotice(view: model, send: send)
                }
                if view.searching {
                    ProgressView().frame(maxWidth: .infinity).otPadding(.lg)
                }
                if view.groups.isEmpty {
                    if !view.searching {
                        EmptyState(
                            icon: view.query.isEmpty ? "magnifyingglass" : "questionmark.circle",
                            text: view.emptyMessage ?? "Search plans, tasks and notes."
                        )
                    }
                } else {
                    ForEach(view.groups, id: \.label) { group in
                        OTVStack(alignment: .leading, spacing: .sm) {
                            SectionHeader(text: group.label, count: group.hits.count)
                            Card {
                                VStack(spacing: 0) {
                                    ForEach(Array(group.hits.enumerated()), id: \.element.id) { index, hit in
                                        if index > 0 { Divider().overlay(Tokens.Colors.border) }
                                        HitRow(hit: hit, send: send)
                                    }
                                }
                            }
                        }
                    }
                }
            }
            .otPadding(.lg)
            .otMaxWidth(.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .searchable(text: $text, prompt: "Search plans, tasks, notes and chats")
        .onChange(of: text) { _, new in
            if new != view.query { send(.setQuery(query: new)) }
        }
        .onSubmit(of: .search) { send(.submitQuery) }
    }
}

private struct HitRow: View {
    let hit: SearchHitView
    let send: (Intent) -> Void

    var body: some View {
        Button {
            if hit.canOpen {
                if let planId = hit.planId {
                    send(.openPlan(planId: planId))
                } else if let chatId = hit.chatId {
                    send(.openChat(chatId: chatId))
                }
            }
        } label: {
            OTVStack(alignment: .leading, spacing: .sm) {
                OTHStack(spacing: .sm) {
                    SoftPill(text: hit.sourceLabel, tone: tone)
                    Text(hit.title)
                        .otFont(.headline)
                        .foregroundStyle(Tokens.Colors.text)
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    if hit.canOpen {
                        Image(systemName: "chevron.right")
                            .otFont(.caption, weight: .semibold)
                            .foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                Text(hit.snippet)
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(3)
                    .multilineTextAlignment(.leading)
            }
            .otPadding(.md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!hit.canOpen)
    }

    private var tone: Tone {
        switch hit.source {
        case .plan: .active
        case .task: .success
        case .note: .warning
        case .chat: .neutral
        }
    }
}
