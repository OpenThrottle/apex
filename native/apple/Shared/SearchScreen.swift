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
            VStack(alignment: .leading, spacing: Tokens.Space.lg) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                if !view.canSearch, let reason = view.offlineReason {
                    Text(reason).font(.otBody).foregroundStyle(Tokens.Colors.textMuted)
                }
                if let notice = view.lexicalNotice {
                    Label(notice, systemImage: "info.circle")
                        .font(.otCaption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                }
                if view.searching {
                    ProgressView().frame(maxWidth: .infinity).padding(Tokens.Space.lg)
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
                        VStack(alignment: .leading, spacing: Tokens.Space.sm) {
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
            .padding(Tokens.Space.lg)
            .frame(maxWidth: 820, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .searchable(text: $text, prompt: "Search plans, tasks and notes")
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
            if hit.canOpen, let planId = hit.planId { send(.openPlan(planId: planId)) }
        } label: {
            VStack(alignment: .leading, spacing: Tokens.Space.xs + 2) {
                HStack(spacing: Tokens.Space.sm) {
                    SoftPill(text: hit.sourceLabel, tone: tone)
                    Text(hit.title)
                        .font(.otHeadline)
                        .foregroundStyle(Tokens.Colors.text)
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    if hit.canOpen {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                Text(hit.snippet)
                    .font(.otCaption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .lineLimit(3)
                    .multilineTextAlignment(.leading)
            }
            .padding(Tokens.Space.md)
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
        }
    }
}
