// A row of underline tabs, each with an optional count (app-core's `UnderlineTabView`). Left and
// Right move to the neighbouring tab, wrapping (app-core's `underlineTabStep`), and pick it.

import SwiftUI

struct UnderlineTabs<Trailing: View>: View {
    let label: String
    let tabs: [UnderlineTabView]
    let pick: (Int) -> Void
    /// Controls drawn at the row's end, on the same rule (Issues' filter buttons).
    @ViewBuilder let trailing: Trailing

    init(
        label: String, tabs: [UnderlineTabView], pick: @escaping (Int) -> Void,
        @ViewBuilder trailing: () -> Trailing
    ) {
        self.label = label
        self.tabs = tabs
        self.pick = pick
        self.trailing = trailing()
    }

    private var current: Int { tabs.firstIndex(where: \.selected) ?? 0 }

    var body: some View {
        // Too narrow for every tab (a phone): the row scrolls sideways rather than wrap a label.
        ViewThatFits(in: .horizontal) {
            row
            ScrollView(.horizontal, showsIndicators: false) { row }
        }
        .overlay(alignment: .bottom) { Rectangle().fill(Tokens.Colors.border).frame(height: 1) }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(label)
        .focusable()
        .focusEffectDisabled()
        .onKeyPress(.rightArrow) { step(1) }
        .onKeyPress(.leftArrow) { step(-1) }
    }

    private var row: some View {
        OTHStack(spacing: .md) {
            ForEach(Array(tabs.enumerated()), id: \.offset) { index, tab in
                Button { pick(index) } label: { UnderlineTab(tab: tab) }
                    .buttonStyle(.plain)
                    .accessibilityLabel(tab.count.map { "\(tab.label), \($0)" } ?? tab.label)
                    .accessibilityAddTraits(tab.selected ? .isSelected : [])
            }
            OTSpacer(minLength: .sm)
            trailing
        }
    }

    private func step(_ delta: Int32) -> KeyPress.Result {
        guard let next = underlineTabStep(current: UInt32(current), len: UInt32(tabs.count), delta: delta)
        else { return .ignored }
        pick(Int(next))
        return .handled
    }
}

private struct UnderlineTab: View {
    let tab: UnderlineTabView

    var body: some View {
        OTHStack(spacing: .xs) {
            if let dot = tab.dot {
                Circle().fill(dot.color).frame(width: Tokens.Layout.dot, height: Tokens.Layout.dot)
                    .accessibilityHidden(true)
            }
            Text(tab.label)
                .otFont(.body, weight: tab.selected ? .semibold : .regular)
            if let count = tab.countLabel {
                Text(count)
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .monospacedDigit()
            }
        }
        .foregroundStyle(tab.selected ? Tokens.Colors.text : Tokens.Colors.textMuted)
        .lineLimit(1)
        .fixedSize()
        .otPadding(.vertical, .sm)
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(tab.selected ? OTTheme.toneActive : Color.clear)
                .frame(height: 2)
        }
        .contentShape(Rectangle())
    }
}

extension UnderlineTabs where Trailing == EmptyView {
    init(label: String, tabs: [UnderlineTabView], pick: @escaping (Int) -> Void) {
        self.init(label: label, tabs: tabs, pick: pick) { EmptyView() }
    }
}
