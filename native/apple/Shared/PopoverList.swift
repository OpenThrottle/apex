// The searchable popover list: a search field, labelled groups, a check on the selected row, a
// footer slot and the keys (Up and Down move, Return chooses, Escape closes). app-core's
// `PopoverListState` ranks, groups and highlights; this draws it inside `PickerShell`. Present it
// with `pickerPresentation` (a popover on macOS, a sheet on iOS).

import SwiftUI

struct SearchPopoverList<Footer: View>: View {
    let title: String
    let placeholder: String
    let items: [PopoverItem]
    /// The id that carries the check.
    let selected: String?
    let onSelect: (String) -> Void
    let onClose: () -> Void
    @ViewBuilder let footer: Footer

    @State private var list = PopoverListState()
    /// Bumped on every change to `list`, which is a reference the view cannot observe.
    @State private var revision = 0

    var body: some View {
        _ = revision
        let view = list.view(items: items, selected: selected)
        return PickerShell(
            title: title, placeholder: placeholder, query: view.query,
            onQuery: { list.setQuery(query: $0); revision += 1 }, enterToggles: true,
            onMove: { list.moveHighlight(items: items, delta: Int32($0)); revision += 1 },
            onSpace: { false },
            onReturn: { if let id = list.choose(items: items) { onSelect(id) } },
            onClose: onClose
        ) {
            ScrollViewReader { proxy in
                ScrollView {
                    OTLazyVStack(alignment: .leading, spacing: .sm) {
                        ForEach(Array(view.groups.enumerated()), id: \.offset) { _, group in
                            PopoverGroup(group: group, onSelect: onSelect)
                        }
                        if let message = view.emptyMessage {
                            Text(message).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                                .otPadding(.sm)
                        }
                    }
                }
                .onChange(of: view.groups.flatMap(\.rows).first(where: \.highlighted)?.id) { _, id in
                    if let id { proxy.scrollTo(id) }
                }
            }
            .frame(minHeight: 140, maxHeight: 320)
            footer
        }
    }
}

extension SearchPopoverList where Footer == EmptyView {
    init(
        title: String, placeholder: String, items: [PopoverItem], selected: String?,
        onSelect: @escaping (String) -> Void, onClose: @escaping () -> Void
    ) {
        self.init(
            title: title, placeholder: placeholder, items: items, selected: selected,
            onSelect: onSelect, onClose: onClose
        ) { EmptyView() }
    }
}

private struct PopoverGroup: View {
    let group: PopoverGroupView
    let onSelect: (String) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xxs) {
            if let label = group.label {
                Text(label)
                    .otFont(.caption, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .otPadding(.horizontal, .sm)
                    .accessibilityAddTraits(.isHeader)
            }
            ForEach(Array(group.rows.enumerated()), id: \.offset) { _, row in
                PopoverRow(row: row) { onSelect(row.id) }
            }
        }
    }
}

private struct PopoverRow: View {
    let row: PopoverRowView
    let choose: () -> Void

    var body: some View {
        Button(action: choose) {
            OTHStack(spacing: .sm) {
                Image(systemName: "checkmark")
                    .otFont(.caption, weight: .semibold)
                    .foregroundStyle(OTTheme.toneActive)
                    .opacity(row.selected ? 1 : 0)
                    .accessibilityHidden(true)
                Text(highlighted(row.title, row.titleHighlights, base: Tokens.Colors.text))
                    .otFont(.body)
                    .lineLimit(1)
                OTSpacer(minLength: .sm)
                if let detail = row.detail {
                    Text(highlighted(detail, row.detailHighlights, base: Tokens.Colors.textMuted))
                        .otFont(.caption)
                        .lineLimit(1)
                }
            }
            .otPadding(.vertical, .xs)
            .otPadding(.horizontal, .sm)
            .background(
                row.highlighted ? OTTheme.toneActive.opacity(Tokens.Opacity.selection) : .clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(row.disabledReason != nil)
        .help(row.disabledReason ?? row.detail ?? "")
        .accessibilityAddTraits(row.selected ? .isSelected : [])
        .accessibilityHint(row.disabledReason ?? "")
        .id(row.id)
    }
}
