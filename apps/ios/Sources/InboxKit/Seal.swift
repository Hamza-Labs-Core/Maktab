import CryptoKit
import Foundation

/// Seals the records of one thing with a key of its own, made from the key of the inbox and
/// the random name of the thing. Each record has its place as nonce, so no nonce comes twice.
struct Seal: Sendable {
    static let overhead = 16
    private let key: SymmetricKey
    private let bound: Data

    init(inbox: SymmetricKey, id: String, purpose: String) {
        key = HKDF<SHA256>.deriveKey(
            inputKeyMaterial: inbox,
            salt: Data(id.utf8),
            info: Data("maktab.inbox.v1.\(purpose)".utf8),
            outputByteCount: 32
        )
        bound = Data("\(purpose):\(id)".utf8)
    }

    func close(_ plain: Data, at place: UInt32) throws -> Data {
        let box = try AES.GCM.seal(plain, using: key, nonce: nonce(place), authenticating: bound)
        return box.ciphertext + box.tag
    }

    func open(_ sealed: Data, at place: UInt32) throws -> Data {
        guard sealed.count > Self.overhead else { throw InboxError.damaged }
        let box = try AES.GCM.SealedBox(
            nonce: nonce(place),
            ciphertext: sealed.dropLast(Self.overhead),
            tag: sealed.suffix(Self.overhead)
        )
        do {
            return try AES.GCM.open(box, using: key, authenticating: bound)
        } catch {
            throw InboxError.damaged
        }
    }

    private func nonce(_ place: UInt32) throws -> AES.GCM.Nonce {
        var bytes = Data(count: 8)
        withUnsafeBytes(of: place.bigEndian) { bytes.append(contentsOf: $0) }
        return try AES.GCM.Nonce(data: bytes)
    }
}
