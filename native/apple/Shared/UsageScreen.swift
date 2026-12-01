// Usage: what the agents cost and how many tokens they used, drawn from `UsageScreenView`. The
// chart is the model's own geometry: path commands in a unit viewport, scaled to the frame here.
// Nothing is computed from the data in Swift.

import SwiftUI

struct UsageScreen: View {
    private let scale = OTScale()
    let view: UsageScreenView
    let send: (Intent) -> Void
    @State private var showEstimate = false
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    private var compact: Bool { sizeClass == .compact }
    #else
    private var compact: Bool { false }
    #endif

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                controls
                if !view.canRefresh, let reason = view.refreshDisabledReason {
                    Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                if let message = view.emptyMessage {
                    EmptyState(icon: "chart.xyaxis.line", text: message)
                } else {
                    headline
                    if compact { providers }
                    chartCard
                    if !compact { providers }
                    tiles
                    breakdown
                }
            }
            .otPadding(.lg)
            .otMaxWidth(.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }

    // MARK: Controls

    private var controls: some View {
        FlowLayout(spacing: .sm) {
            Segmented(
                label: "Range",
                choices: view.ranges.map { c in SegmentChoice(label: c.label, selected: c.selected) { send(.setUsageRange(range: c.range)) } }
            )
            Segmented(
                label: "Metric",
                choices: view.metrics.map { c in SegmentChoice(label: c.label, selected: c.selected) { send(.setUsageMetric(metric: c.metric)) } }
            )
            providerPicker
            Button { send(.refreshUsage) } label: {
                Text(view.loading ? "Scanning…" : "Refresh").otFont(.caption, weight: .semibold)
            }
            .disabled(!view.canRefresh)
            .help(view.canRefresh ? "Scan the agents' transcripts again" : (view.refreshDisabledReason ?? ""))
        }
    }

    private var providerPicker: some View {
        Picker("Provider", selection: Binding<String?>(
            get: { view.provider },
            set: { send(.setUsageProvider(provider: $0)) }
        )) {
            Text("All providers").tag(String?.none)
            ForEach(view.providers, id: \.key) { Text($0.label).tag(String?.some($0.key)) }
        }
        .labelsHidden()
        .fixedSize()
    }

    // MARK: Headline

    private var headline: some View {
        Card {
            OTVStack(alignment: .leading, spacing: .xs) {
                OTHStack(alignment: .firstTextBaseline, spacing: .sm) {
                    Text(view.headline).otFont(.title, weight: .bold).foregroundStyle(Tokens.Colors.text)
                    if view.estimated {
                        Button { showEstimate.toggle() } label: {
                            Text("est.")
                                .otFont(.caption, weight: .semibold)
                                .foregroundStyle(Tokens.Colors.textMuted)
                                .otPadding(.horizontal, .xs)
                                .otPadding(.vertical, .xxs)
                                .background(Tokens.Colors.border, in: RoundedRectangle(cornerRadius: 4))
                        }
                        .buttonStyle(.plain)
                        .help(view.estimateNote ?? "")
                        .accessibilityLabel("Estimated from list prices")
                    }
                }
                caption(view.sessionsLabel)
                if let note = view.headlineNote { caption(note) }
                if showEstimate, let note = view.estimateNote { caption(note) }
                if let ms = view.lastScannedAtMs {
                    let date = Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
                    caption("Scanned \(date.formatted(.relative(presentation: .named)))")
                }
            }
            .otPadding(.md)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func caption(_ text: String) -> some View {
        Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
    }

    // MARK: Chart

    private var chartCard: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            SectionHeader(text: view.chartTitle)
            Card {
                OTVStack(alignment: .leading, spacing: .md) {
                    if let note = view.chartNote {
                        Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    } else {
                        UsageChart(chart: view.chart, providers: view.providers)
                    }
                    if let bar = view.costBar { CostBar(bar: bar) }
                }
                .otPadding(.md)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    // MARK: Providers

    @ViewBuilder private var providers: some View {
        if !view.providers.isEmpty {
            OTVStack(alignment: .leading, spacing: .sm) {
                SectionHeader(text: "Providers")
                Card {
                    VStack(spacing: 0) {
                        ForEach(Array(view.providers.enumerated()), id: \.element.key) { index, row in
                            if index > 0 { Divider().overlay(Tokens.Colors.border) }
                            ProviderRow(row: row) {
                                send(.setUsageProvider(provider: row.selected ? nil : row.key))
                            }
                        }
                    }
                }
            }
        }
    }

    // MARK: Tiles

    @ViewBuilder private var tiles: some View {
        if !view.tiles.isEmpty {
            LazyVGrid(columns: [GridItem(.adaptive(minimum: scale(130)), spacing: scale(.sm))], spacing: scale(.sm)) {
                ForEach(view.tiles, id: \.key) { tile in
                    Card {
                        OTVStack(alignment: .leading, spacing: .xs) {
                            caption(tile.label)
                            Text(tile.value).otFont(.headline).foregroundStyle(Tokens.Colors.text)
                        }
                        .otPadding(.md)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
        }
    }

    // MARK: Breakdown

    private var breakdown: some View {
        OTVStack(alignment: .leading, spacing: .sm) {
            OTHStack(spacing: .sm) {
                SectionHeader(text: view.breakdownTitle)
                Segmented(
                    label: "Breakdown",
                    choices: view.breakdowns.map { c in SegmentChoice(label: c.label, selected: c.selected) { send(.setUsageBreakdown(breakdown: c.breakdown)) } }
                )
            }
            Card {
                // Fills the card like the Dioxus table; scrolls sideways only when it cannot fit.
                ViewThatFits(in: .horizontal) {
                    breakdownGrid
                    ScrollView(.horizontal, showsIndicators: false) { breakdownGrid }
                }
            }
        }
    }

    private var breakdownGrid: some View {
        Grid(alignment: .trailing, horizontalSpacing: Tokens.Space.md, verticalSpacing: 0) {
            GridRow {
                header("")
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .gridColumnAlignment(.leading)
                header("Input")
                header("Output")
                header("Cache")
                header("Cost")
                header("Sessions")
            }
            ForEach(view.breakdownRows, id: \.id) { row in
                Divider().overlay(Tokens.Colors.border).gridCellColumns(6)
                GridRow {
                    cell(row.label, muted: false).gridColumnAlignment(.leading)
                    cell(row.input, muted: false)
                    cell(row.output, muted: false)
                    cell(row.cache, muted: false)
                    cell(row.cost, muted: false)
                    cell(row.sessions, muted: true)
                }
            }
        }
        .otPadding(.horizontal, .md)
    }

    private func header(_ text: String) -> some View {
        Text(text).otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
            .otPadding(.vertical, .sm)
    }

    private func cell(_ text: String, muted: Bool) -> some View {
        Text(text).otFont(.body)
            .foregroundStyle(muted ? Tokens.Colors.textMuted : Tokens.Colors.text)
            .lineLimit(1)
            .otPadding(.vertical, .sm)
    }
}

// MARK: - Colours

/// The colour of a design token such as `chart-claude`; unknown names fall back to "other".
private func tokenColor(_ token: String) -> Color {
    switch token {
    case "chart-claude": Tokens.Colors.chartClaude
    case "chart-codex": Tokens.Colors.chartCodex
    default: Tokens.Colors.chartOther
    }
}

/// The tone of a cost-by-type segment, as the Dioxus screen colours it.
private func segmentColor(_ key: String) -> Color {
    switch key {
    case "input": Tokens.Colors.toneActive
    case "cacheRead": Tokens.Colors.toneSuccess
    case "cacheWrite": Tokens.Colors.toneWarning
    default: Tokens.Colors.toneNeutral
    }
}

// MARK: - Pieces

private struct SegmentChoice {
    let label: String
    let selected: Bool
    let action: () -> Void
}

/// A row of mutually exclusive choices in one bordered strip.
private struct Segmented: View {
    let label: String
    let choices: [SegmentChoice]

    var body: some View {
        HStack(spacing: 0) {
            ForEach(Array(choices.enumerated()), id: \.offset) { index, choice in
                if index > 0 { Rectangle().fill(Tokens.Colors.border).frame(width: 1) }
                Button(action: choice.action) {
                    Text(choice.label)
                        .otFont(.caption, weight: .semibold)
                        .foregroundStyle(choice.selected ? Tokens.Colors.text : Tokens.Colors.textMuted)
                        .otPadding(.vertical, .xs)
                        .otPadding(.horizontal, .md)
                        .background(choice.selected ? Tokens.Colors.border : Color.clear)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(choice.selected ? .isSelected : [])
            }
        }
        .background(Tokens.Colors.surface)
        .clipShape(RoundedRectangle(cornerRadius: Tokens.Radius.sm))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(label)
    }
}

/// The time-series chart: grid, y labels and x labels around the series paths.
private struct UsageChart: View {
    let chart: TimeSeriesChart
    let providers: [UsageProviderRowView]
    private let scale = OTScale()

    private func color(for key: String) -> Color {
        providers.first { $0.key == key }.map { tokenColor($0.colorToken) } ?? Tokens.Colors.chartOther
    }

    var body: some View {
        if chart.series.allSatisfy({ $0.line.isEmpty }) {
            EmptyView()
        } else {
            let height = scale(180)
            HStack(alignment: .top, spacing: scale(.sm)) {
                // Y labels, centred on their grid line.
                GeometryReader { geometry in
                    ForEach(Array(chart.yTicks.enumerated()), id: \.offset) { _, tick in
                        Text(tick.label)
                            .otFont(.caption)
                            .foregroundStyle(Tokens.Colors.textMuted)
                            .fixedSize()
                            .frame(width: geometry.size.width, alignment: .trailing)
                            .position(x: geometry.size.width / 2, y: geometry.size.height * tick.y)
                    }
                }
                .frame(width: scale(48), height: height)

                VStack(spacing: scale(.xs)) {
                    plot.frame(height: height)
                    xLabels.frame(height: scale(18))
                }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Usage over time")
        }
    }

    private var plot: some View {
        GeometryReader { geometry in
            let size = geometry.size
            let unit = CGAffineTransform(scaleX: size.width, y: size.height)
            ZStack {
                ForEach(Array(chart.yTicks.enumerated()), id: \.offset) { _, tick in
                    Path { path in
                        path.move(to: CGPoint(x: 0, y: tick.y))
                        path.addLine(to: CGPoint(x: 1, y: tick.y))
                    }
                    .applying(unit)
                    .stroke(Tokens.Colors.border, lineWidth: 1)
                }
                ForEach(chart.series, id: \.key) { series in
                    let tint = color(for: series.key)
                    if !series.area.isEmpty {
                        unitPath(series.area).applying(unit).fill(tint.opacity(0.15))
                    }
                    unitPath(series.line).applying(unit)
                        .stroke(tint, style: StrokeStyle(lineWidth: 2, lineCap: .round, lineJoin: .round))
                }
            }
        }
    }

    private var xLabels: some View {
        GeometryReader { geometry in
            ForEach(chart.xLabels, id: \.index) { label in
                Text(label.label)
                    .otFont(.caption)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .fixedSize()
                    .position(x: geometry.size.width * label.x, y: geometry.size.height / 2)
            }
        }
    }
}

/// A chart's path commands as a `Path` in the unit square.
private func unitPath(_ commands: [PathCommand]) -> Path {
    Path { path in
        for command in commands {
            switch command {
            case let .moveTo(x, y): path.move(to: CGPoint(x: x, y: y))
            case let .lineTo(x, y): path.addLine(to: CGPoint(x: x, y: y))
            case let .cubicTo(c1x, c1y, c2x, c2y, x, y):
                path.addCurve(
                    to: CGPoint(x: x, y: y),
                    control1: CGPoint(x: c1x, y: c1y),
                    control2: CGPoint(x: c2x, y: c2y)
                )
            case .close: path.closeSubpath()
            }
        }
    }
}

/// Cost by token kind: segments sized by width, and a legend.
private struct CostBar: View {
    private let scale = OTScale()
    let bar: ProportionBar

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text("Cost by type").otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
            GeometryReader { geometry in
                let segments = bar.segments.filter { $0.width > 0 }
                let gaps = CGFloat(max(0, segments.count - 1)) * scale(.xxs)
                let usable = max(0, geometry.size.width - gaps)
                let total = segments.reduce(0) { $0 + $1.width }
                HStack(spacing: scale(.xxs)) {
                    ForEach(segments, id: \.key) { segment in
                        Rectangle()
                            .fill(segmentColor(segment.key))
                            .frame(width: total > 0 ? usable * segment.width / total : 0)
                            .help(segment.label)
                    }
                }
            }
            .frame(height: Tokens.Space.md)
            .clipShape(RoundedRectangle(cornerRadius: Tokens.Radius.sm))
            FlowLayout(spacing: .md) {
                ForEach(bar.segments, id: \.key) { segment in
                    OTHStack(spacing: .xs) {
                        RoundedRectangle(cornerRadius: 2)
                            .fill(segmentColor(segment.key))
                            .frame(width: Tokens.Space.sm, height: Tokens.Space.sm)
                        Text(segment.label).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
            }
        }
    }
}

/// One provider: tapping it filters to it, or clears the filter when it already is.
private struct ProviderRow: View {
    let row: UsageProviderRowView
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            OTHStack(spacing: .md) {
                RoundedRectangle(cornerRadius: 2)
                    .fill(tokenColor(row.colorToken))
                    .frame(width: Tokens.Space.sm, height: Tokens.Space.sm)
                OTVStack(alignment: .leading, spacing: .xs) {
                    Text(row.label).otFont(.body, weight: .medium).foregroundStyle(Tokens.Colors.text)
                    Capsule()
                        .fill(Tokens.Colors.border)
                        .frame(height: Tokens.Space.xs)
                        .overlay(alignment: .leading) {
                            GeometryReader { geometry in
                                Rectangle()
                                    .fill(tokenColor(row.colorToken))
                                    .frame(width: geometry.size.width * CGFloat(max(0, min(1, row.share))))
                            }
                        }
                        .clipShape(Capsule())
                    Text("\(row.sessions) · \(row.tokens)")
                        .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                OTVStack(alignment: .trailing, spacing: .xxs) {
                    Text(row.value).otFont(.body, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                    Text(row.shareLabel).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                }
                .fixedSize()
            }
            .otPadding(.md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(row.selected ? Tokens.Colors.border : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(row.selected ? .isSelected : [])
    }
}

/// Wraps its children onto new lines, like a flex-wrap row.
private struct FlowLayout<Content: View>: View {
    let spacing: OTSpace
    @ViewBuilder let content: Content
    private let scale = OTScale()

    var body: some View {
        WrapLayout(spacing: scale(spacing)) { content }
    }
}

private struct WrapLayout: Layout {
    let spacing: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        arrange(width: proposal.width ?? .infinity, subviews: subviews).size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let result = arrange(width: bounds.width, subviews: subviews)
        for (subview, origin) in zip(subviews, result.origins) {
            subview.place(at: CGPoint(x: bounds.minX + origin.x, y: bounds.minY + origin.y), proposal: .unspecified)
        }
    }

    private func arrange(width: CGFloat, subviews: Subviews) -> (size: CGSize, origins: [CGPoint]) {
        var origins: [CGPoint] = []
        var x: CGFloat = 0, y: CGFloat = 0, rowHeight: CGFloat = 0, maxX: CGFloat = 0
        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > 0, x + size.width > width {
                x = 0
                y += rowHeight + spacing
                rowHeight = 0
            }
            origins.append(CGPoint(x: x, y: y))
            x += size.width + spacing
            rowHeight = max(rowHeight, size.height)
            maxX = max(maxX, x - spacing)
        }
        return (CGSize(width: maxX, height: y + rowHeight), origins)
    }
}
