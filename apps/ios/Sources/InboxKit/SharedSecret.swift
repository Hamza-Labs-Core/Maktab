import Foundation
import Security

/// 32 random bytes in the Keychain. They leave neither this device nor an unlocked phone.
public struct SharedSecret: Sendable {
    let name: String
    /// The name in the Info.plist of the Keychain group that the app and its extension share.
    let group: String?

    /// Seals what is shared with the app.
    static let inbox = SharedSecret(name: "inbox", group: "MaktabKeychainGroup")
    /// Seals journals and diagnostics of the app. The extension has no way to it.
    public static let device = SharedSecret(name: "device", group: nil)

    /// The bytes, or nil when there are none and none may be made, or the phone is locked.
    public func load(create: Bool) -> Data? {
        var found: CFTypeRef?
        var query = item
        query[kSecReturnData] = true
        switch SecItemCopyMatching(query as CFDictionary, &found) {
        case errSecSuccess: return (found as? Data).flatMap { $0.count == 32 ? $0 : nil }
        case errSecItemNotFound where create: return make()
        default: return nil
        }
    }

    private func make() -> Data? {
        var bytes = Data(count: 32)
        let made = bytes.withUnsafeMutableBytes { SecRandomCopyBytes(kSecRandomDefault, 32, $0.baseAddress!) }
        guard made == errSecSuccess else { return nil }
        var new = item
        new[kSecValueData] = bytes
        new[kSecAttrAccessible] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        return SecItemAdd(new as CFDictionary, nil) == errSecSuccess ? bytes : nil
    }

    private var item: [CFString: Any] {
        var query: [CFString: Any] = [
            kSecClass: kSecClassGenericPassword,
            kSecAttrService: "dev.hamzalabs.maktab.\(name)",
            kSecAttrAccount: "key",
            kSecUseDataProtectionKeychain: true,
        ]
        if let group, let value = Bundle.main.object(forInfoDictionaryKey: group) as? String {
            query[kSecAttrAccessGroup] = value
        }
        return query
    }
}
