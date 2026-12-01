// Small shared pieces: tone colours, pills, banners, cards, fonts and date formatting.

import SwiftUI

extension Tone {
    var color: Color {
        switch self {
        case .neutral: Tokens.Colors.toneNeutral
        case .active: Tokens.Colors.toneActive
        case .success: Tokens.Colors.toneSuccess
        case .warning: Tokens.Colors.toneWarning
        case .danger: Tokens.Colors.toneDanger
        }
    }
}

/// A design-token text size. Every piece of text in the app takes one, so the user's text size
/// (⌘+ / ⌘− on macOS, Dynamic Type on iOS) reaches all of it.
enum OTTextSize {
    case caption, body, mono, headline, title

    var points: CGFloat {
        switch self {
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
        case .caption: .caption
        case .body, .mono: .body
        case .headline: .headline
        case .title: .title
        }
    }

    var defaultWeight: Font.Weight {
        switch self {
        case .headline, .title: .semibold
        case .caption, .body, .mono: .regular
        }
    }

    var defaultDesign: Font.Design {
        self == .mono ? .monospaced : .default
    }
}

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
        content.font(.system(size: (points * scale).rounded(), weight: weight, design: design))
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
        case let .search(view): view.stale
        case .settings: false
        case let .chatList(view, _): view.stale
        case let .chat(_, list): list.stale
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
            .padding(.vertical, 2)
            .padding(.horizontal, Tokens.Space.sm)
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
            .padding(.vertical, 2)
            .padding(.horizontal, Tokens.Space.sm)
            .background(tone.color.opacity(0.14), in: Capsule())
    }
}

/// The tone dot of a row; an active row pulses.
struct StatusDot: View {
    let tone: Tone
    var active = false
    @State private var dim = false

    var body: some View {
        Circle()
            .fill(tone.color)
            .frame(width: 8, height: 8)
            .opacity(active && dim ? 0.35 : 1)
            .onAppear {
                guard active else { return }
                withAnimation(.easeInOut(duration: 0.7).repeatForever(autoreverses: true)) { dim = true }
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
            .padding(.vertical, Tokens.Space.sm)
            .padding(.horizontal, Tokens.Space.md)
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
        HStack(spacing: Tokens.Space.sm) {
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
        VStack(spacing: Tokens.Space.md) {
            Image(systemName: icon)
                .font(.system(size: 32))
                .foregroundStyle(Tokens.Colors.textMuted)
            Text(text)
                .otFont(.body)
                .foregroundStyle(Tokens.Colors.textMuted)
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .padding(Tokens.Space.xl * 2)
    }
}
