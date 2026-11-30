// The plans list: filter chips with counts, then one row per plan.

import SwiftUI

struct PlansScreen: View {
    let view: PlansView
    let send: (Intent) -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Tokens.Space.md) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                FilterChips(chips: view.filters, send: send)
                if view.rows.isEmpty {
                    if view.loading {
                        ProgressView().frame(maxWidth: .infinity).padding(Tokens.Space.xl)
                    } else {
                        EmptyState(icon: "tray", text: view.emptyMessage ?? "No plans.")
                    }
                } else {
                    LazyVStack(spacing: Tokens.Space.sm) {
                        ForEach(view.rows, id: \.id) { row in
                            Button { send(.openPlan(planId: row.id)) } label: { PlanRow(row: row) }
                                .buttonStyle(.plain)
                        }
                    }
                }
            }
            .padding(Tokens.Space.lg)
        }
        .refreshable { send(.refresh) }
    }
}

private struct FilterChips: View {
    let chips: [FilterChipView]
    let send: (Intent) -> Void

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: Tokens.Space.sm) {
                ForEach(chips, id: \.label) { chip in
                    Button { send(.setPlanFilter(filter: chip.filter)) } label: {
                        HStack(spacing: Tokens.Space.xs + 2) {
                            Text(chip.label)
                            Text("\(chip.count)").opacity(0.7)
                        }
                        .font(.ot(Tokens.FontSize.body, weight: chip.selected ? .semibold : .regular))
                        .foregroundStyle(chip.selected ? Color.white : Tokens.Colors.text)
                        .padding(.vertical, Tokens.Space.xs + 2)
                        .padding(.horizontal, Tokens.Space.md)
                        .background(
                            chip.selected ? Tokens.Colors.toneActive : Tokens.Colors.surfaceRaised,
                            in: Capsule()
                        )
                        .overlay(Capsule().stroke(chip.selected ? Color.clear : Tokens.Colors.border))
                    }
                    .buttonStyle(.plain)
                }
            }
        }
    }
}

private struct PlanRow: View {
    let row: PlanRowView

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: Tokens.Space.sm) {
                HStack(alignment: .firstTextBaseline, spacing: Tokens.Space.sm) {
                    StatusDot(tone: row.tone, active: row.isActive)
                    Text(row.title)
                        .font(.otHeadline)
                        .foregroundStyle(Tokens.Colors.text)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)
                    Spacer(minLength: Tokens.Space.sm)
                    SoftPill(text: row.statusLabel, tone: row.tone)
                }
                ProgressBar(value: row.progress, tone: row.tone == .neutral ? .active : row.tone)
                HStack {
                    Text(row.category)
                    Spacer()
                    Text(row.progressLabel)
                }
                .font(.otCaption)
                .foregroundStyle(Tokens.Colors.textMuted)
            }
            .padding(Tokens.Space.md)
            .contentShape(Rectangle())
        }
    }
}
