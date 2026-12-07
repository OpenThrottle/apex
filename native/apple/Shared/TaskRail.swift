// The task rail: a list of rows under group headers (a plan's tasks under their waves), the
// current row highlighted. It draws app-core's `RailView` and calls back with a row's id. On a
// wide window it is a column beside the main pane; on a narrow one it is a sheet shown while
// `open`. `TaskRailLayout` picks between them.

import SwiftUI

/// The rail beside (wide) or over (narrow) `main`. `wide` comes from the host screen's width.
struct TaskRailLayout<Main: View, Head: View>: View {
    let view: RailView
    let title: String
    let wide: Bool
    @Binding var open: Bool
    let onSelect: (String) -> Void
    /// The column's width on a wide window; the plan and task screens' list width when nil.
    var railWidth: CGFloat?
    @ViewBuilder let head: Head
    @ViewBuilder let main: Main

    var body: some View {
        if wide {
            HStack(spacing: 0) {
                TaskRail(view: view, title: title, onSelect: onSelect, head: { head })
                    .frame(width: railWidth ?? OTScale()(Tokens.Layout.list))
                Divider()
                main.frame(maxWidth: .infinity)
            }
        } else {
            main.sheet(isPresented: $open) {
                NavigationStack {
                    TaskRail(view: view, title: title, onSelect: { id in
                        open = false
                        onSelect(id)
                    }, head: { head })
                    .navigationTitle(title)
                    #if os(iOS)
                    .navigationBarTitleDisplayMode(.inline)
                    #endif
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("Hide \(title)") { open = false }
                        }
                    }
                }
            }
        }
    }
}

extension TaskRailLayout where Head == EmptyView {
    init(
        view: RailView, title: String, wide: Bool, open: Binding<Bool>,
        onSelect: @escaping (String) -> Void, railWidth: CGFloat? = nil, @ViewBuilder main: () -> Main
    ) {
        self.init(
            view: view, title: title, wide: wide, open: open, onSelect: onSelect,
            railWidth: railWidth, head: { EmptyView() }, main: main
        )
    }
}

/// The scrolling column of rows.
struct TaskRail<Head: View>: View {
    let view: RailView
    let title: String
    let onSelect: (String) -> Void
    /// Drawn above the rows (a progress strip); it scrolls with them.
    @ViewBuilder let head: Head

    private var selectedId: String? {
        view.groups.lazy.flatMap(\.rows).first(where: \.selected)?.id
    }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                OTLazyVStack(alignment: .leading, spacing: .xxs) {
                    head
                    ForEach(Array(view.groups.enumerated()), id: \.offset) { _, group in
                        RailGroup(group: group, onSelect: onSelect)
                    }
                }
                .otPadding(.sm)
            }
            // Keep the selected row on screen after a step; `scrollTo` with no anchor moves only
            // as far as it must.
            .onChange(of: selectedId) { _, id in
                if let id { proxy.scrollTo(id) }
            }
        }
        .background(Tokens.Colors.surface)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(title)
    }
}

private struct RailGroup: View {
    let group: RailGroupView
    let onSelect: (String) -> Void

    var body: some View {
        if group.header != nil || group.note != nil {
            OTHStack(spacing: .sm) {
                Text(group.header ?? "")
                    .otFont(.caption, weight: .semibold)
                    .accessibilityAddTraits(.isHeader)
                OTSpacer(minLength: .sm)
                Text(group.note ?? "").otFont(.caption)
            }
            .foregroundStyle(Tokens.Colors.textMuted)
            .otPadding(.horizontal, .sm)
            .otPadding(.top, .sm)
        }
        ForEach(group.rows, id: \.id) { row in
            RailRow(row: row) { onSelect(row.id) }
        }
    }
}

private struct RailRow: View {
    private let scale = OTScale()
    let row: RailRowView
    let select: () -> Void

    var body: some View {
        Button(action: select) {
            OTHStack(spacing: .sm) {
                if let icon = row.icon {
                    StateIconView(icon: icon, tone: row.tone).frame(width: scale(12), height: scale(12))
                } else {
                    Circle().fill(row.tone.color).frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                }
                Text(row.key)
                    .otFont(.caption, design: .monospaced)
                    .foregroundStyle(Tokens.Colors.textMuted)
                Text(row.title).otFont(.body).lineLimit(1)
                OTSpacer(minLength: .sm)
                if let status = row.status {
                    Text(status).otFont(.caption).foregroundStyle(row.tone.color).lineLimit(1)
                }
            }
            .otPadding(.vertical, .xs)
            .otPadding(.horizontal, .sm)
            .background(
                row.selected ? OTTheme.toneActive.opacity(Tokens.Opacity.selection) : .clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(row.selected ? .isSelected : [])
        .id(row.id)
    }
}
