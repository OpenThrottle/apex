// The plans list: filter chips with counts, then one row per plan.

import SwiftUI

struct PlansScreen: View {
    let view: PlansView
    let send: (Intent) -> Void

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .md) {
                if view.loading && !view.rows.isEmpty {
                    // A refresh over rows already on screen: a quiet line, not a banner.
                    OTHStack(spacing: .sm) {
                        ProgressView().controlSize(.small)
                        Text("Updating…").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                FilterChips(chips: view.filters, send: send)
                if !view.projects.isEmpty || view.projectFilter != nil {
                    ProjectFilter(view: view, send: send)
                }
                if view.rows.isEmpty {
                    if view.loading {
                        ProgressView().frame(maxWidth: .infinity).otPadding(.xl)
                    } else {
                        EmptyState(icon: "tray", text: view.emptyMessage ?? "No plans.")
                    }
                } else {
                    OTLazyVStack(spacing: .sm) {
                        ForEach(view.rows, id: \.id) { row in
                            Button { send(.openPlan(planId: row.id)) } label: { PlanRow(row: row) }
                                .buttonStyle(.plain)
                        }
                        LoadMoreFooter(view: view, send: send)
                    }
                }
            }
            .otPadding(.lg)
        }
        .refreshable { send(.refresh) }
    }
}

/// The end of the list: scrolling it into view asks for the next page, and a spinner shows while
/// it loads. It follows `canLoadMore`, which app-core turns off while a page is on its way, so the
/// view never asks twice for one page. It is keyed by the row count, so a page that leaves it on
/// screen still makes a fresh view whose `onAppear` asks for the page after.
private struct LoadMoreFooter: View {
    let view: PlansView
    let send: (Intent) -> Void

    var body: some View {
        if view.loadingMore {
            ProgressView().frame(maxWidth: .infinity).otPadding(.lg)
        } else if view.canLoadMore {
            Color.clear
                .frame(height: 1)
                .id(view.rows.count)
                .onAppear { send(.loadMorePlans) }
        }
    }
}

private struct FilterChips: View {
    let chips: [FilterChipView]
    let send: (Intent) -> Void

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            OTHStack(spacing: .sm) {
                ForEach(chips, id: \.label) { chip in
                    Button { send(.setPlanFilter(filter: chip.filter)) } label: {
                        OTHStack(spacing: .sm) {
                            Text(chip.label)
                            Text("\(chip.count)").opacity(0.7)
                        }
                        .otFont(.body, weight: chip.selected ? .semibold : .regular)
                        .foregroundStyle(chip.selected ? Color.white : Tokens.Colors.text)
                        .otPadding(.vertical, .sm)
                        .otPadding(.horizontal, .md)
                        .background(
                            chip.selected ? OTTheme.toneActive : Tokens.Colors.surfaceRaised,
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

/// Narrows the list to one project, or back to all of them.
private struct ProjectFilter: View {
    let view: PlansView
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .sm) {
            if let project = view.projectFilter {
                ProjectBadgeView(badge: project.badge, size: .small)
            }
            Picker("Project", selection: Binding<String?>(
                get: { view.projectFilter?.id },
                set: { send(.setPlanProjectFilter(projectId: $0)) }
            )) {
                Text("All projects").tag(String?.none)
                ForEach(view.projects, id: \.id) { project in
                    Text(project.name).tag(String?.some(project.id))
                }
            }
            .otFont(.body)
            Spacer(minLength: 0)
        }
    }
}

struct PlanRow: View {
    let row: PlanRowView

    var body: some View {
        Card {
            OTVStack(alignment: .leading, spacing: .sm) {
                OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
                    StatusDot(tone: row.tone, active: row.isActive)
                    Text(row.title)
                        .otFont(.headline)
                        .foregroundStyle(Tokens.Colors.text)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)
                    OTSpacer(minLength: .sm)
                    if let project = row.project {
                        ProjectBadgeView(badge: project.badge, size: .small)
                            .help(project.name)
                    }
                    SoftPill(text: row.statusLabel, tone: row.tone)
                }
                ProgressBar(value: row.progress, tone: row.tone == .neutral ? .active : row.tone)
                HStack {
                    Text(row.category)
                    Spacer()
                    Text(row.progressLabel)
                }
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
            }
            .otPadding(.md)
            .contentShape(Rectangle())
        }
    }
}
