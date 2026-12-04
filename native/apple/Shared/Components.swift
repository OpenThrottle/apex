// Small shared pieces: tone colours, pills, banners, cards, fonts and date formatting.

import SwiftUI

extension Tone {
    var color: Color {
        switch self {
        case .neutral: Tokens.Colors.toneNeutral
        case .active: OTTheme.toneActive
        case .success: Tokens.Colors.toneSuccess
        case .warning: Tokens.Colors.toneWarning
        case .danger: Tokens.Colors.toneDanger
        }
    }
}

/// A design-token text size. Every piece of text in the app takes one, so the user's text size
/// (⌘+ / ⌘− on macOS, Dynamic Type on iOS) reaches all of it.
enum OTTextSize {
    case micro, caption, body, mono, headline, title

    var points: CGFloat {
        switch self {
        case .micro: Tokens.FontSize.micro
        case .caption: Tokens.FontSize.caption
        case .body: Tokens.FontSize.body
        case .mono: Tokens.FontSize.mono
        case .headline: Tokens.FontSize.headline
        case .title: Tokens.FontSize.title
        }
    }

    /// The Dynamic Type style the size follows on iOS.
    var textStyle: Font.TextStyle {
        switch self {
        case .micro: .caption2
        case .caption: .caption
        case .body, .mono: .body
        case .headline: .headline
        case .title: .title
        }
    }

    var defaultWeight: Font.Weight {
        switch self {
        case .headline, .title: .semibold
        case .micro, .caption, .body, .mono: .regular
        }
    }

    var defaultDesign: Font.Design {
        self == .mono ? .monospaced : .default
    }

    /// The line height token, as a multiple of the font size (ADR-26).
    var lineHeight: CGFloat {
        switch self {
        case .micro, .caption, .body: Tokens.LineHeight.body
        case .mono: Tokens.LineHeight.code
        case .headline, .title: Tokens.LineHeight.tight
        }
    }
}

/// The line height SwiftUI already gives the system font, as a multiple of its size. `lineSpacing`
/// adds to it, so the token's extra room is what is left above this.
private let naturalLineHeight: CGFloat = 1.2

extension EnvironmentValues {
    /// The user's text size as a multiplier of the token sizes (`textScaleFactor`): 1 by default.
    @Entry var otTextScale: CGFloat = 1
}

private struct OTFont: ViewModifier {
    let size: OTTextSize
    let weight: Font.Weight
    let design: Font.Design
    @Environment(\.otTextScale) private var scale
    /// The token size, one step larger on touch screens, and scaled by Dynamic Type there.
    @ScaledMetric private var points: CGFloat

    init(size: OTTextSize, weight: Font.Weight, design: Font.Design) {
        self.size = size
        self.weight = weight
        self.design = design
        #if os(iOS)
        _points = ScaledMetric(wrappedValue: size.points + 2, relativeTo: size.textStyle)
        #else
        _points = ScaledMetric(wrappedValue: size.points, relativeTo: size.textStyle)
        #endif
    }

    func body(content: Content) -> some View {
        let pointSize = (points * scale).rounded()
        content
            .font(design == .monospaced
                ? .otMono(size: pointSize, weight: weight)
                : .otUI(size: pointSize, weight: weight))
            .lineSpacing(max(0, (size.lineHeight - naturalLineHeight) * pointSize))
    }
}

extension View {
    /// A token font that follows the user's text size.
    func otFont(
        _ size: OTTextSize, weight: Font.Weight? = nil, design: Font.Design? = nil
    ) -> some View {
        modifier(OTFont(
            size: size, weight: weight ?? size.defaultWeight, design: design ?? size.defaultDesign
        ))
    }
}

extension ScreenView {
    /// Whether the screen shows cached data: the daemon is unreachable, or the first load has not
    /// finished (or failed).
    var stale: Bool {
        switch self {
        case let .plans(view): view.stale
        case let .planDetail(view): view.stale
        case let .taskDetail(view): view.stale
        case let .run(view): view.stale
        case let .projects(view): view.stale
        case let .projectDetail(view): view.stale
        case let .projectEditor(view): view.stale
        case let .repositories(view): view.stale
        case let .repositoryDetail(view): view.stale
        case let .issues(view): view.stale
        case let .search(view): view.stale
        case let .usage(view): view.stale
        case .settings: false
        case let .chatList(view, _): view.stale
        case let .chat(_, list): list.stale
        case let .scheduled(view): view.stale
        case let .scheduleDetail(view, _): view.stale
        case let .scheduleEditor(view, _, _): view.stale
        }
    }
}

func formatDate(ms: Int64) -> String {
    Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
        .formatted(date: .abbreviated, time: .shortened)
}

/// A solid capsule label.
struct Pill: View {
    let text: String
    let tone: Tone

    var body: some View {
        Text(text)
            .otFont(.caption, weight: .semibold)
            .foregroundStyle(.white)
            .otPadding(.vertical, .xxs)
            .otPadding(.horizontal, .sm)
            .background(tone.color, in: Capsule())
    }
}

/// A tinted label: tone text on a faint tone background.
struct SoftPill: View {
    let text: String
    let tone: Tone

    var body: some View {
        Text(text)
            .otFont(.caption, weight: .semibold)
            .foregroundStyle(tone.color)
            .otPadding(.vertical, .xxs)
            .otPadding(.horizontal, .sm)
            .background(tone.color.opacity(0.14), in: Capsule())
    }
}

/// The tone dot of a row; an active row pulses, unless Reduce Motion is on.
struct StatusDot: View {
    let tone: Tone
    var active = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        // The pulse runs on Core Animation (PulsingDot): a SwiftUI repeating animation re-lays out
        // the whole window every frame.
        if active && !reduceMotion {
            PulsingDot(color: tone.color).frame(width: 8, height: 8)
        } else {
            Circle().fill(tone.color).frame(width: 8, height: 8)
        }
    }
}

struct Banner: View {
    let text: String
    let tone: Tone

    var body: some View {
        Text(text)
            .otFont(.body)
            .foregroundStyle(.white)
            .otPadding(.vertical, .sm)
            .otPadding(.horizontal, .md)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(tone.color, in: RoundedRectangle(cornerRadius: Tokens.Radius.sm))
    }
}

struct ProgressBar: View {
    let value: Float
    var tone: Tone = .active

    var body: some View {
        // Drawn by hand: the system bar greys out when the window is inactive and ignores the tone.
        Capsule()
            .fill(Tokens.Colors.border)
            .frame(height: 6)
            .overlay(alignment: .leading) {
                GeometryReader { geometry in
                    Capsule()
                        .fill(tone.color)
                        .frame(width: geometry.size.width * CGFloat(max(0, min(1, value))))
                }
            }
    }
}

/// A raised, bordered container.
struct Card<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        content
            .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
            .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.border))
    }
}

struct SectionHeader: View {
    let text: String
    var count: Int?

    var body: some View {
        OTHStack(spacing: .sm) {
            Text(text).otFont(.headline).foregroundStyle(Tokens.Colors.text)
            if let count {
                Text("\(count)").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// A button's disabled reason, shown under it.
struct Reason: View {
    let text: String?

    var body: some View {
        if let text {
            Text(text)
                .otFont(.caption)
                .foregroundStyle(Tokens.Colors.textMuted)
                .multilineTextAlignment(.leading)
                .frame(maxWidth: 220, alignment: .leading)
        }
    }
}

struct EmptyState: View {
    let icon: String
    let text: String

    var body: some View {
        OTVStack(spacing: .md) {
            Image(systemName: icon)
                .font(.system(size: 32))
                .foregroundStyle(Tokens.Colors.textMuted)
            Text(text)
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.textMuted)
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .otPadding(.xl)
    }
}

// MARK: - Text fields

extension OTTheme {
    /// The border of a focused text field: the user's accent when they picked one.
    static var inputFocus: Color { OTAccent.shared.color ?? Tokens.Colors.inputBorderFocus }
}

extension View {
    /// The one text-field surface: the input background and border, with the focus border while
    /// `focused`. Padding is the caller's, so a container (the chat composer) can wear it too.
    func otFieldSurface(focused: Bool, radius: CGFloat = Tokens.Radius.sm) -> some View {
        background(Tokens.Colors.inputBackground, in: RoundedRectangle(cornerRadius: radius))
            .overlay(
                RoundedRectangle(cornerRadius: radius)
                    .strokeBorder(focused ? OTTheme.inputFocus : Tokens.Colors.inputBorder, lineWidth: 1)
            )
    }

    /// The one text-field style, for every `TextField`, `SecureField` and `TextEditor`: plain
    /// text on the input surface with token padding. It tracks focus itself; a field whose caller
    /// already holds a `FocusState` uses `otField(focused:)` instead.
    func otField() -> some View { modifier(OTField()) }

    /// `otField()` for a field the caller focuses itself: pass that focus state's value.
    func otField(focused: Bool) -> some View {
        textFieldStyle(.plain)
            .otPadding(.vertical, .xs)
            .otPadding(.horizontal, .sm)
            .otFieldSurface(focused: focused)
    }
}

private struct OTField: ViewModifier {
    @FocusState private var focused: Bool

    func body(content: Content) -> some View {
        content
            .focused($focused)
            .otField(focused: focused)
    }
}

/// Lays its subviews out left to right, wrapping to a new row when the next one would not fit;
/// `spacing` is both the gap between items and between rows.
struct WrapLayout: Layout {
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

/// Holds a large view value (a whole chat, its transcript included) by reference. SwiftUI compares
/// a view's stored properties each time its parent redraws, and for an `Equatable` value that is a
/// deep `==`: with a chat in four nested views, that compared the whole transcript four times on
/// every push of a streaming reply. Through this wrapper it compares one pointer, so the view simply
/// redraws whenever its parent hands it a value; views below it skip their own unchanged parts
/// (`TurnBlock`, `ComposerSlot`).
@propertyWrapper
struct ByReference<Value> {
    private final class Box {
        let value: Value
        init(_ value: Value) { self.value = value }
    }

    private let box: Box

    init(wrappedValue: Value) { box = Box(wrappedValue) }

    var wrappedValue: Value { box.value }
}
