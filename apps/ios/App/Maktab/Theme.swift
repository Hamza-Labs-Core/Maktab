import MaktabKit
import MaktabMobile
import SwiftUI

/// Cashmere: warm ivory by day, warm obsidian by night, royal purple for what can be done.
struct Palette: Sendable {
    let dark: Bool
    let ground: Color
    let card: Color
    let raised: Color
    /// Behind the paper.
    let desk: Color
    let text: Color
    let soft: Color
    /// Purple as text. On obsidian it needs a lighter tone than as a fill.
    let accent: Color
    let fill: Color
    let onFill: Color
    let line: Color
    /// The border of something to type in. It must be seen against `card` (3:1 or more).
    let edge: Color
    let alarm: Color
    let onAlarm: Color

    init(dark: Bool) {
        func pick(_ light: UInt32, _ night: UInt32) -> Color { Color(hex: dark ? night : light) }
        self.dark = dark
        ground = pick(0xFAF8F5, 0x181617)
        card = pick(0xFFFDFB, 0x211E1F)
        raised = pick(0xF3EFEA, 0x262324)
        desk = pick(0xEDE8E2, 0x302C2D)
        text = pick(0x1F1B1A, 0xF1EBE8)
        soft = pick(0x5B524D, 0xC5BAB5)
        accent = pick(0x7C3AED, 0xB79AF8)
        fill = pick(0xEDE4FD, 0x7C3AED)
        onFill = pick(0x3B1382, 0xFFFFFF)
        line = pick(0xDDD5CC, 0x443E40)
        edge = pick(0x8A7F78, 0x857B7C)
        alarm = pick(0xFBE4E1, 0x5C1914)
        onAlarm = pick(0x6B120C, 0xFBE4E1)
    }

    /// The ground and the ink of a signature badge.
    func badge(_ state: SignatureState) -> (Color, Color) {
        switch state {
        case .verified: (Color(hex: dark ? 0x14432E : 0xD9F5E5), Color(hex: dark ? 0xB9F2D3 : 0x0B4A2B))
        case .signed: (Color(hex: dark ? 0x3B2A63 : 0xEDE4FD), Color(hex: dark ? 0xE3D6FD : 0x3B1382))
        case .modified: (alarm, onAlarm)
        case .unavailable: (Color(hex: dark ? 0x4A3510 : 0xFDF0D5), Color(hex: dark ? 0xFCE3B0 : 0x5C3D05))
        case .unsigned: (Color(hex: dark ? 0x332E30 : 0xEFE9E1), Color(hex: dark ? 0xF1EBE8 : 0x2B2724))
        }
    }
}

extension Color {
    init(hex: UInt32) {
        let part = Pen.parts(hex)
        self.init(.sRGB, red: part[0], green: part[1], blue: part[2], opacity: 1)
    }
}

extension EnvironmentValues {
    @Entry var words = Words(.english)
    @Entry var palette = Palette(dark: false)
}

/// Gives a screen or a sheet the language, the direction and the colours that were chosen.
private struct Dressed: ViewModifier {
    let settings: AppSettings
    @Environment(\.colorScheme) private var scheme

    func body(content: Content) -> some View {
        let palette = Palette(dark: scheme == .dark)
        content
            .foregroundStyle(palette.text)
            .tint(palette.accent)
            .environment(\.palette, palette)
            .environment(\.words, Words(settings.language))
            .environment(\.locale, settings.language.locale)
            .environment(\.layoutDirection, settings.language.rtl ? .rightToLeft : .leftToRight)
    }
}

extension View {
    func dressed(_ settings: AppSettings) -> some View { modifier(Dressed(settings: settings)) }
}

extension Appearance {
    var scheme: ColorScheme? {
        switch self {
        case .system: nil
        case .light: .light
        case .dark: .dark
        }
    }
}
