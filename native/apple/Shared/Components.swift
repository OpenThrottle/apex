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

extension Font {
    /// A token font size, one step larger on touch screens.
    static func ot(_ size: CGFloat, weight: Font.Weight = .regular) -> Font {
        #if os(iOS)
        .system(size: size + 2, weight: weight)
        #else
        .system(size: size, weight: weight)
        #endif
    }

    static var otBody: Font { ot(Tokens.FontSize.body) }
    static var otCaption: Font { ot(Tokens.FontSize.caption) }
    static var otHeadline: Font { ot(Tokens.FontSize.body + 2, weight: .semibold) }
    static var otTitle: Font { ot(Tokens.FontSize.title, weight: .semibold) }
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
        case let .search(view): view.stale
        case .settings: false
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
            .font(.ot(Tokens.FontSize.caption, weight: .semibold))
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
            .font(.ot(Tokens.FontSize.caption, weight: .semibold))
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
            .font(.otBody)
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
            Text(text).font(.otHeadline).foregroundStyle(Tokens.Colors.text)
            if let count {
                Text("\(count)").font(.otCaption).foregroundStyle(Tokens.Colors.textMuted)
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
                .font(.otCaption)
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
                .font(.otBody)
                .foregroundStyle(Tokens.Colors.textMuted)
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .padding(Tokens.Space.xl * 2)
    }
}
