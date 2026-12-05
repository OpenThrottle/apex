// The project badge: the project's picture when the app holds it, else its abbreviation on its
// colour. One view for every place a project shows (lists, detail, editor preview, plan rows,
// pickers). Its size is a step times the text size, so it follows Dynamic Type and text zoom.

import SwiftUI

#if os(macOS)
import AppKit
#else
import UIKit
#endif

extension EnvironmentValues {
    /// Looks a project's cached picture up in the app (`AppHandle.avatar`); nil until it arrives.
    /// The shell injects it; previews get a lookup that finds nothing.
    @Entry var otAvatar = AvatarLookup { _ in nil }
}

/// The lookup as a value that compares equal to every other, so a new closure on each shell render
/// does not invalidate every badge; a badge asks it for the picture each time it draws anyway.
struct AvatarLookup: Equatable {
    let find: (AvatarRef) -> AvatarImage?
    init(_ find: @escaping (AvatarRef) -> AvatarImage?) { self.find = find }
    static func == (_: AvatarLookup, _: AvatarLookup) -> Bool { true }
}

/// How big a badge is drawn.
enum BadgeSize {
    /// Beside a line of text (plan rows, chips, pickers).
    case small
    /// A list row's leading badge.
    case medium
    /// A detail header or the editor's preview.
    case large

    fileprivate var side: CGFloat {
        switch self {
        case .small: 20
        case .medium: 36
        case .large: 56
        }
    }
}

/// A decoded picture, remembered by project and version so a redraw does not decode again.
private let avatarCache = NSCache<NSString, AvatarBox>()

private final class AvatarBox {
    let image: Image
    init(_ image: Image) { self.image = image }
}

func image(from data: Data) -> Image? {
    #if os(macOS)
    NSImage(data: data).map { Image(nsImage: $0) }
    #else
    UIImage(data: data).map { Image(uiImage: $0) }
    #endif
}

struct ProjectBadgeView: View {
    let badge: ProjectBadge
    var size: BadgeSize = .medium
    /// A picture the user just picked and has not saved: it wins over the stored one.
    var preview: Data?
    @Environment(\.otAvatar) private var lookup
    @Environment(\.otTextScale) private var scale
    @ScaledMetric private var metric: CGFloat

    init(badge: ProjectBadge, size: BadgeSize = .medium, preview: Data? = nil) {
        self.badge = badge
        self.size = size
        self.preview = preview
        _metric = ScaledMetric(wrappedValue: size.side, relativeTo: .body)
    }

    var body: some View {
        let side = (metric * scale).rounded()
        ZStack {
            if let picture = picture {
                picture.resizable().scaledToFill()
            } else {
                Text(size == .small ? String(badge.abbreviation.prefix(2)) : badge.abbreviation)
                    .font(.otUI(size: (side * 0.4).rounded(), weight: .semibold))
                    .foregroundStyle(Color(hex: badge.textColorHex) ?? .white)
                    .minimumScaleFactor(0.5)
                    .lineLimit(1)
            }
        }
        .frame(width: side, height: side)
        .background(Color(hex: badge.colorHex) ?? Tokens.Colors.toneNeutral)
        .clipShape(RoundedRectangle(cornerRadius: side * 0.22))
        .accessibilityHidden(true)
    }

    private var picture: Image? {
        if let preview { return image(from: preview) }
        guard let ref = badge.avatar else { return nil }
        let key = "\(ref.projectId)#\(ref.version)" as NSString
        if let hit = avatarCache.object(forKey: key) { return hit.image }
        guard let stored = lookup.find(ref), let decoded = image(from: stored.bytes) else { return nil }
        avatarCache.setObject(AvatarBox(decoded), forKey: key)
        return decoded
    }
}

/// A badge and the project's name, as one line.
struct ProjectLabel: View {
    let project: ProjectRefView

    var body: some View {
        OTHStack(spacing: .sm) {
            ProjectBadgeView(badge: project.badge, size: .small)
            Text(project.name).otFont(.body).foregroundStyle(Tokens.Colors.text)
        }
    }
}

extension Color {
    /// `#RRGGBB` (the `#` is optional), or nil when it is not a colour.
    init?(hex: String) {
        var text = hex.trimmingCharacters(in: .whitespaces)
        if text.hasPrefix("#") { text.removeFirst() }
        guard text.count == 6, let value = UInt32(text, radix: 16) else { return nil }
        self.init(
            .sRGB,
            red: Double((value >> 16) & 0xFF) / 255,
            green: Double((value >> 8) & 0xFF) / 255,
            blue: Double(value & 0xFF) / 255
        )
    }

    /// `#RRGGBB` in sRGB, upper-case: what `SetProjectColor` takes.
    var hexString: String {
        #if os(macOS)
        let native = NSColor(self).usingColorSpace(.sRGB) ?? .black
        let (r, g, b) = (native.redComponent, native.greenComponent, native.blueComponent)
        #else
        var (r, g, b, a): (CGFloat, CGFloat, CGFloat, CGFloat) = (0, 0, 0, 0)
        UIColor(self).getRed(&r, green: &g, blue: &b, alpha: &a)
        #endif
        func byte(_ value: CGFloat) -> Int { Int((max(0, min(1, value)) * 255).rounded()) }
        return String(format: "#%02X%02X%02X", byte(r), byte(g), byte(b))
    }
}
