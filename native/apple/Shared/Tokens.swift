// Generated from crates/design-tokens/tokens.toml by `cargo xtask tokens`. Do not edit.

import SwiftUI

public enum Tokens {
    public enum Colors {
        public static let border = Color(light: (0xE3, 0xE3, 0xE8), dark: (0x3A, 0x3A, 0x3C))
        public static let chartClaude = Color(light: (0xC2, 0x57, 0x0C), dark: (0xF0, 0x8A, 0x4B))
        public static let chartCodex = Color(light: (0x0E, 0x7C, 0x86), dark: (0x4C, 0xC3, 0xCE))
        public static let chartOther = Color(light: (0x6B, 0x54, 0xB8), dark: (0xA5, 0x93, 0xE8))
        public static let codeBackground = Color(light: (0xEE, 0xEE, 0xF1), dark: (0x23, 0x23, 0x26))
        public static let logBackground = Color(light: (0xF7, 0xF7, 0xF9), dark: (0x14, 0x14, 0x16))
        public static let quoteRule = Color(light: (0xC7, 0xC7, 0xCC), dark: (0x48, 0x48, 0x4A))
        public static let surface = Color(light: (0xFF, 0xFF, 0xFF), dark: (0x1C, 0x1C, 0x1E))
        public static let surfaceRaised = Color(light: (0xF4, 0xF4, 0xF6), dark: (0x2C, 0x2C, 0x2E))
        public static let text = Color(light: (0x1D, 0x1D, 0x1F), dark: (0xF5, 0xF5, 0xF7))
        public static let textMuted = Color(light: (0x6E, 0x6E, 0x73), dark: (0xA1, 0xA1, 0xA6))
        public static let toneActive = Color(light: (0x0A, 0x66, 0xD8), dark: (0x4C, 0x9A, 0xFF))
        public static let toneDanger = Color(light: (0xC5, 0x22, 0x1F), dark: (0xFF, 0x69, 0x61))
        public static let toneNeutral = Color(light: (0x8E, 0x8E, 0x93), dark: (0x8E, 0x8E, 0x93))
        public static let toneSuccess = Color(light: (0x1E, 0x8E, 0x3E), dark: (0x34, 0xC7, 0x59))
        public static let toneWarning = Color(light: (0xB2, 0x6A, 0x00), dark: (0xFF, 0xB3, 0x40))
    }

    public enum Space {
        public static let lg: CGFloat = 20
        public static let md: CGFloat = 12
        public static let sm: CGFloat = 8
        public static let xl: CGFloat = 32
        public static let xs: CGFloat = 4
        public static let xxs: CGFloat = 2
    }

    public enum Radius {
        public static let md: CGFloat = 10
        public static let sm: CGFloat = 6
    }

    public enum Layout {
        public static let list: CGFloat = 272
        public static let reading: CGFloat = 820
        public static let sidebar: CGFloat = 188
    }

    public enum FontSize {
        public static let body: CGFloat = 13
        public static let caption: CGFloat = 11
        public static let headline: CGFloat = 15
        public static let mono: CGFloat = 12
        public static let title: CGFloat = 20
    }

    public enum LineHeight {
        public static let body: CGFloat = 1.5
        public static let code: CGFloat = 1.5
        public static let none: CGFloat = 1.0
        public static let tight: CGFloat = 1.25
    }
}

extension Color {
    /// A colour that follows the light or dark appearance.
    init(light: (Int, Int, Int), dark: (Int, Int, Int)) {
        func components(_ rgb: (Int, Int, Int)) -> (CGFloat, CGFloat, CGFloat) {
            (CGFloat(rgb.0) / 255, CGFloat(rgb.1) / 255, CGFloat(rgb.2) / 255)
        }
        let (lr, lg, lb) = components(light)
        let (dr, dg, db) = components(dark)
        #if os(macOS)
        self.init(nsColor: NSColor(name: nil) { appearance in
            appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
                ? NSColor(srgbRed: dr, green: dg, blue: db, alpha: 1)
                : NSColor(srgbRed: lr, green: lg, blue: lb, alpha: 1)
        })
        #else
        self.init(uiColor: UIColor { traits in
            traits.userInterfaceStyle == .dark
                ? UIColor(red: dr, green: dg, blue: db, alpha: 1)
                : UIColor(red: lr, green: lg, blue: lb, alpha: 1)
        })
        #endif
    }
}
