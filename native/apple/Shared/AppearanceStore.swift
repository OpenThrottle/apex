// The user's appearance (colour scheme, palette, accent, fonts, the terminal's look), persisted in UserDefaults as the
// JSON app-core normalises. The store decides nothing: every change goes through app-core's
// `appearanceWith*`, and `appearanceView` says what to draw. It then points `Tokens.currentPaletteId`
// and the font helper at the result. Neither is observable, so the app root carries
// `.id(store.refreshId)` (see `otAppearance`), which rebuilds the shell when a palette or font
// changes. The accent is read through the store (an `@Observable`), so it refreshes views without
// the rebuild: that keeps a colour picker alive while it is dragged.

import Observation
import SwiftUI

@Observable @MainActor
final class AppearanceStore {
    /// The one store: `Tone.active` and the font helper read it from anywhere.
    static let shared = AppearanceStore()

    static let defaultsKey = "appearance"

    @ObservationIgnored private let defaults: UserDefaults
    private(set) var prefs: AppearancePrefs
    private(set) var view: AppearanceView

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        let loaded = defaults.string(forKey: Self.defaultsKey)
            .map { appearancePrefsFromJson(json: $0) } ?? appearancePrefsDefault()
        prefs = loaded
        view = appearanceView(prefs: loaded)
        apply()
    }

    // MARK: Changes

    func setScheme(_ scheme: AppearanceScheme) { update(appearanceWithScheme(prefs: prefs, scheme: scheme)) }
    func setPalette(_ id: String) { update(appearanceWithPalette(prefs: prefs, palette: id)) }
    func setAccent(_ hex: String?) { update(appearanceWithAccent(prefs: prefs, accent: hex)) }
    func setUiFont(_ font: FontChoice) { update(appearanceWithUiFont(prefs: prefs, font: font)) }
    func setMonoFont(_ font: FontChoice) { update(appearanceWithMonoFont(prefs: prefs, font: font)) }
    func setTerminalFont(_ font: TerminalFont) { update(appearanceWithTerminalFont(prefs: prefs, font: font)) }
    func setTerminalFontSize(_ points: Int64) {
        update(appearanceWithTerminalFontSize(prefs: prefs, points: points))
    }
    func setTerminalTheme(_ id: String) { update(appearanceWithTerminalTheme(prefs: prefs, theme: id)) }

    private func update(_ next: AppearancePrefs) {
        guard next != prefs else { return }
        prefs = next
        view = appearanceView(prefs: next)
        defaults.set(appearancePrefsToJson(prefs: next), forKey: Self.defaultsKey)
        apply()
    }

    /// Point the non-observable globals at the current choice.
    private func apply() {
        Tokens.currentPaletteId = view.palette
        OTAccent.shared.color = accentColor
        OTFonts.ui = OTFontSpec(family: view.uiFontFamily, design: view.uiFontDesign.swiftUI)
        OTFonts.mono = OTFontSpec(family: view.monoFontFamily, design: prefs.monoFont.monoDesign)
    }

    // MARK: What the root applies

    /// `nil` follows the system.
    var colorScheme: ColorScheme? {
        switch prefs.scheme {
        case .system: nil
        case .light: .light
        case .dark: .dark
        }
    }

    /// The accent, or nil for the palette's own.
    var accentColor: Color? { view.accent.flatMap { Color(hex: $0) } }

    /// Changes whenever a palette or font does: the root's identity, so the shell redraws.
    var refreshId: String {
        "\(view.palette)|\(view.uiFontFamily ?? "-")|\(view.uiFontDesign)|\(view.monoFontFamily ?? "-")|\(prefs.monoFont)"
    }
}

extension FontDesign {
    fileprivate var swiftUI: Font.Design {
        switch self {
        case .default: .default
        case .serif: .serif
        case .monospaced: .monospaced
        }
    }
}

extension FontChoice {
    /// The design a code font draws in when it names no family.
    fileprivate var monoDesign: Font.Design {
        switch self {
        case .systemMono: .monospaced
        case .serif: .serif
        case .system, .custom: .default
        }
    }
}

/// `Tone.active` and every other "active" colour: the accent when one is set, else the palette's.
enum OTTheme {
    static var toneActive: Color { OTAccent.shared.color ?? Tokens.Colors.toneActive }
    /// A selected row, a chat bubble, a drop target: the accent at the selection opacity.
    static var selection: Color { toneActive.opacity(Tokens.Opacity.selection) }
    /// A tinted card's fill and its outline: the accent at the wash and outline opacities.
    static var wash: Color { toneActive.opacity(Tokens.Opacity.wash) }
    static var outline: Color { toneActive.opacity(Tokens.Opacity.outline) }
}

/// The accent, held apart from the main-actor store so any view can read it; being `@Observable`,
/// a view that reads it redraws when the accent changes.
@Observable final class OTAccent: @unchecked Sendable {
    static let shared = OTAccent()
    var color: Color?
}

// MARK: - Fonts

struct OTFontSpec {
    var family: String?
    var design: Font.Design
}

/// The chosen UI and code fonts, set by the store. Read them through `Font.otUI` / `Font.otMono`.
enum OTFonts {
    nonisolated(unsafe) static var ui = OTFontSpec(family: nil, design: .default)
    nonisolated(unsafe) static var mono = OTFontSpec(family: nil, design: .monospaced)

    static func font(_ spec: OTFontSpec, size: CGFloat, weight: Font.Weight) -> Font {
        if let family = spec.family {
            return Font.custom(family, fixedSize: size).weight(weight)
        }
        return .system(size: size, weight: weight, design: spec.design)
    }

    /// The same choice as a platform font, for the composer's text view.
    static func platformFont(mono: Bool, size: CGFloat, weight: ComposerFont.Weight) -> ComposerFont {
        let spec = mono ? Self.mono : ui
        if let family = spec.family, let custom = ComposerFont(name: family, size: size) {
            return custom
        }
        let system = ComposerFont.systemFont(ofSize: size, weight: weight)
        switch spec.design {
        case .monospaced: return ComposerFont.monospacedSystemFont(ofSize: size, weight: weight)
        case .serif:
            #if os(macOS)
            let descriptor = system.fontDescriptor.withDesign(.serif)
            return descriptor.flatMap { NSFont(descriptor: $0, size: size) } ?? system
            #else
            let descriptor = system.fontDescriptor.withDesign(.serif)
            return descriptor.map { UIFont(descriptor: $0, size: size) } ?? system
            #endif
        default: return system
        }
    }
}

extension Font {
    /// The chosen UI font at a point size.
    static func otUI(size: CGFloat, weight: Font.Weight = .regular) -> Font {
        OTFonts.font(OTFonts.ui, size: size, weight: weight)
    }

    /// The chosen code font at a point size.
    static func otMono(size: CGFloat, weight: Font.Weight = .regular) -> Font {
        OTFonts.font(OTFonts.mono, size: size, weight: weight)
    }
}

// MARK: - Root

private struct AppearanceRoot: ViewModifier {
    let store: AppearanceStore

    func body(content: Content) -> some View {
        content
            .environment(store)
            .preferredColorScheme(store.colorScheme)
            .tint(store.accentColor)
            .id(store.refreshId)
    }
}

extension View {
    /// Apply the user's appearance: scheme, accent tint, and a rebuild when palette or fonts change.
    /// Put it on the shell, not on a view that owns state which must survive (the models).
    @MainActor func otAppearance() -> some View {
        modifier(AppearanceRoot(store: .shared))
    }
}
