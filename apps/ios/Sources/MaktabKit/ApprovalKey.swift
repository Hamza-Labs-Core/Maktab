import Foundation
import LocalAuthentication
import MaktabMobile
import Security

/// The P-256 key that approves documents on this device. It stays in the Secure Enclave, and
/// each signature needs a new look at the face or the finger of the person.
public enum ApprovalKey {
    private static let tag = Data("dev.hamzalabs.maktab.approval".utf8)

    public static var available: Bool {
        LAContext().canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: nil)
    }

    /// Ask the person, then sign `message`. The answer is good for this one signature.
    /// The prompt of the system blocks, so this runs away from the main thread.
    public static func sign(_ message: Data, reason: String) async throws -> Approval {
        try await Task.detached(priority: .userInitiated) { try signNow(message, reason: reason) }.value
    }

    private static func signNow(_ message: Data, reason: String) throws -> Approval {
        let prompt = LAContext()
        prompt.localizedReason = reason
        prompt.touchIDAuthenticationAllowableReuseDuration = 0
        defer { prompt.invalidate() }
        // After a new face or finger was added, the old key cannot be found any more.
        let key = try load(prompt) ?? create(prompt)
        guard let open = SecKeyCopyPublicKey(key), let point = SecKeyCopyExternalRepresentation(open, nil) as Data? else {
            throw MobileError.KeyLocked
        }
        var failure: Unmanaged<CFError>?
        guard let signature = SecKeyCreateSignature(key, .ecdsaSignatureMessageX962SHA256, message as CFData, &failure) else {
            throw outcome(failure?.takeRetainedValue())
        }
        return Approval(signatureDer: signature as Data, publicKey: point)
    }

    static func outcome(_ error: CFError?) -> MobileError {
        guard let error else { return .KeyLocked }
        let code = CFErrorGetCode(error)
        let cancelled = [LAError.userCancel, .appCancel, .systemCancel].map(\.rawValue)
        if CFErrorGetDomain(error) as String == LAError.errorDomain, cancelled.contains(code) { return .Cancelled }
        return code == Int(errSecUserCanceled) ? .Cancelled : .KeyLocked
    }

    private static func load(_ prompt: LAContext) throws -> SecKey? {
        var found: CFTypeRef?
        let status = SecItemCopyMatching([
            kSecClass: kSecClassKey,
            kSecAttrApplicationTag: tag,
            kSecAttrKeyType: kSecAttrKeyTypeECSECPrimeRandom,
            kSecUseDataProtectionKeychain: true,
            kSecUseAuthenticationContext: prompt,
            kSecReturnRef: true,
        ] as [CFString: Any] as CFDictionary, &found)
        switch status {
        case errSecSuccess: return (found as! SecKey)
        case errSecItemNotFound: return nil
        default: throw MobileError.KeyLocked
        }
    }

    private static func create(_ prompt: LAContext) throws -> SecKey {
        _ = try DeviceKeys.create(
            tag: tag,
            flags: [.biometryCurrentSet, .privateKeyUsage],
            access: kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly
        )
        // Read again, so that the key asks with the words of this prompt.
        guard let key = try load(prompt) else { throw MobileError.KeyLocked }
        return key
    }
}
