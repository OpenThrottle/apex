// Spacing that follows the user's text size (ADR-26): padding, stack gaps and the widths that hold
// text grow with ⌘+ / ⌘− on macOS and with Dynamic Type on iOS, exactly as `otFont` does for type.
// Views never pass a bare `Tokens.Space` or a number; they name an `OTSpace` instead.

import SwiftUI

/// A design-token space.
enum OTSpace {
    case xxs, xs, sm, md, lg, xl

    var points: CGFloat {
        switch self {
        case .xxs: Tokens.Space.xxs
        case .xs: Tokens.Space.xs
        case .sm: Tokens.Space.sm
        case .md: Tokens.Space.md
        case .lg: Tokens.Space.lg
        case .xl: Tokens.Space.xl
        }
    }
}

/// A design-token width for a column of text.
enum OTWidth {
    case sidebar, list, reading

    var points: CGFloat {
        switch self {
        case .sidebar: Tokens.Layout.sidebar
        case .list: Tokens.Layout.list
        case .reading: Tokens.Layout.reading
        }
    }
}

/// The multiplier for every size measured in text. Hold one in a view (`private let scale =
/// OTScale()`) and call it: `scale(.md)`, `scale(.reading)`.
struct OTScale: DynamicProperty {
    @Environment(\.otTextScale) private var textScale
    /// Dynamic Type's factor, in percent: 100 on macOS, which has no Dynamic Type.
    @ScaledMetric(relativeTo: .body) private var dynamicType: CGFloat = 100

    var factor: CGFloat { textScale * dynamicType / 100 }

    func callAsFunction(_ space: OTSpace) -> CGFloat { (space.points * factor).rounded() }
    func callAsFunction(_ width: OTWidth) -> CGFloat { (width.points * factor).rounded() }
    /// A one-off size measured in text, such as a panel's width or its drop from the window top.
    func callAsFunction(_ points: CGFloat) -> CGFloat { (points * factor).rounded() }
}

private struct OTPadding: ViewModifier {
    let edges: Edge.Set
    let points: CGFloat
    private let scale = OTScale()

    init(edges: Edge.Set, points: CGFloat) {
        self.edges = edges
        self.points = points
    }

    func body(content: Content) -> some View {
        content.padding(edges, scale(points))
    }
}

private struct OTMaxWidth: ViewModifier {
    let width: OTWidth
    let alignment: Alignment
    private let scale = OTScale()

    init(width: OTWidth, alignment: Alignment) {
        self.width = width
        self.alignment = alignment
    }

    func body(content: Content) -> some View {
        content.frame(maxWidth: scale(width), alignment: alignment)
    }
}

extension View {
    /// Token padding that follows the user's text size.
    func otPadding(_ edges: Edge.Set, _ space: OTSpace) -> some View {
        otPadding(edges, points: space.points)
    }

    /// One-off padding (not a token step) that still follows the user's text size.
    func otPadding(_ edges: Edge.Set, points: CGFloat) -> some View {
        modifier(OTPadding(edges: edges, points: points))
    }

    /// Token padding on every edge.
    func otPadding(_ space: OTSpace) -> some View {
        otPadding(.all, space)
    }

    /// A text column no wider than a token width.
    func otMaxWidth(_ width: OTWidth, alignment: Alignment = .center) -> some View {
        modifier(OTMaxWidth(width: width, alignment: alignment))
    }
}

/// A `VStack` whose gap is a token space.
struct OTVStack<Content: View>: View {
    let alignment: HorizontalAlignment
    let spacing: OTSpace
    let content: Content
    private let scale = OTScale()

    init(
        alignment: HorizontalAlignment = .center, spacing: OTSpace,
        @ViewBuilder content: () -> Content
    ) {
        self.alignment = alignment
        self.spacing = spacing
        self.content = content()
    }

    var body: some View {
        VStack(alignment: alignment, spacing: scale(spacing)) { content }
    }
}

/// A `LazyVStack` whose gap is a token space.
struct OTLazyVStack<Content: View>: View {
    let alignment: HorizontalAlignment
    let spacing: OTSpace
    let content: Content
    private let scale = OTScale()

    init(
        alignment: HorizontalAlignment = .center, spacing: OTSpace,
        @ViewBuilder content: () -> Content
    ) {
        self.alignment = alignment
        self.spacing = spacing
        self.content = content()
    }

    var body: some View {
        LazyVStack(alignment: alignment, spacing: scale(spacing)) { content }
    }
}

/// An `HStack` whose gap is a token space.
struct OTHStack<Content: View>: View {
    let alignment: VerticalAlignment
    let spacing: OTSpace
    let content: Content
    private let scale = OTScale()

    init(
        alignment: VerticalAlignment = .center, spacing: OTSpace,
        @ViewBuilder content: () -> Content
    ) {
        self.alignment = alignment
        self.spacing = spacing
        self.content = content()
    }

    var body: some View {
        HStack(alignment: alignment, spacing: scale(spacing)) { content }
    }
}

/// A `Spacer` whose least length is a token space.
struct OTSpacer: View {
    let minLength: OTSpace
    private let scale = OTScale()

    init(minLength: OTSpace) {
        self.minLength = minLength
    }

    var body: some View {
        Spacer(minLength: scale(minLength))
    }
}
