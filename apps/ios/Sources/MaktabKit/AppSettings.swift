import Foundation
import Observation

public enum Language: String, CaseIterable, Sendable {
    case english = "en"
    case arabic = "ar"

    public var rtl: Bool { self == .arabic }
    public var other: Language { self == .english ? .arabic : .english }
    public var locale: Locale { Locale(identifier: rawValue) }

    /// What the device speaks, or English.
    public static func ofDevice(_ preferred: [String] = Locale.preferredLanguages) -> Language {
        preferred.lazy.compactMap { Language(rawValue: String($0.prefix(2))) }.first ?? .english
    }
}

public enum Appearance: String, CaseIterable, Sendable {
    case system, light, dark
}

/// What the person chose. Nothing here says anything about a document.
@MainActor
@Observable
public final class AppSettings {
    public static let regions = ["me-ksa", "eu", "us"]

    @ObservationIgnored private let stored: UserDefaults

    public var language: Language { didSet { stored.set(language.rawValue, forKey: "language") } }
    public var appearance: Appearance { didSet { stored.set(appearance.rawValue, forKey: "appearance") } }
    /// Cover documents while the app is not in front.
    public var coverContent: Bool { didSet { stored.set(coverContent, forKey: "cover") } }
    /// The home region that the account was made in. It decides where requests may go.
    public var region: String { didSet { stored.set(region, forKey: "region") } }

    public init(_ stored: UserDefaults = .standard) {
        self.stored = stored
        language = stored.string(forKey: "language").flatMap(Language.init) ?? .ofDevice()
        appearance = stored.string(forKey: "appearance").flatMap(Appearance.init) ?? .system
        coverContent = stored.object(forKey: "cover") as? Bool ?? true
        region = stored.string(forKey: "region") ?? Self.regions[0]
    }
}
