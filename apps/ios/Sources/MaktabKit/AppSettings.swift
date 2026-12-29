import Foundation
import Observation
import Security
import MaktabMobile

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

/// Private to the app, device-bound and excluded from the share extension's access group.
struct SavedAccount: Codable, Sendable {
    let home: String
    let issued: UInt64
    let response: Data

    func session() throws -> NativeSession { try nativeTokens(body: response, nowUnix: issued) }
    func id() throws -> String { try sessionAccount(access: session().access, region: home) }

    private static var item: [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: "dev.hamzalabs.maktab.account",
         kSecAttrAccount as String: "native"]
    }

    static func load() -> SavedAccount? {
        var query = item
        query[kSecReturnData as String] = true
        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data else { return nil }
        return try? JSONDecoder().decode(Self.self, from: data)
    }

    func save() throws {
        let changes: [String: Any] = [kSecValueData as String: try JSONEncoder().encode(self),
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly]
        let result = SecItemUpdate(Self.item as CFDictionary, changes as CFDictionary)
        if result == errSecSuccess { return }
        guard result == errSecItemNotFound,
              SecItemAdd(Self.item.merging(changes) { _, new in new } as CFDictionary, nil) == errSecSuccess
        else { throw MobileError.KeyLocked }
    }

    static func clear() throws {
        let result = SecItemDelete(item as CFDictionary)
        guard result == errSecSuccess || result == errSecItemNotFound else { throw MobileError.KeyLocked }
    }
}
