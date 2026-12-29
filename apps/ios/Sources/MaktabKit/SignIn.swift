import Foundation
import MaktabMobile
import Observation
import Security

public enum SignInState: Sendable {
    case none, working, closed, cancelled, offline, done
}

/// The browser of the system. It returns the address that ended the sign-in, and throws
/// `MobileError.Cancelled` when the person closed it.
@MainActor
public protocol SignInBrowser: AnyObject {
    func open(_ page: URL, until redirect: URL) async throws -> URL
}

/// Sign in with the browser of the system (RFC 8252). The core makes the requests and checks
/// the answers. This class sends them and lets the Keychain sign the proof.
@MainActor
@Observable
public final class SignIn {
    public private(set) var state: SignInState = .none
    @ObservationIgnored private let core: CoreActor
    @ObservationIgnored private let send: Sender

    public typealias Sender = @Sendable (URLRequest) async throws -> (Data, URLResponse)

    /// `send` is only replaced in tests.
    public init(core: CoreActor, send: Sender? = nil) {
        self.core = core
        self.send = send ?? Self.sender()
    }

    /// No cookies, no cache and no redirects: the answer comes from the home region or from nobody.
    private nonisolated static func sender() -> Sender {
        let options = URLSessionConfiguration.ephemeral
        options.httpCookieStorage = nil
        options.urlCache = nil
        options.timeoutIntervalForRequest = 15
        let session = URLSession(configuration: options)
        return { try await session.data(for: $0, delegate: NoRedirects()) }
    }

    public func begin(region: String, organisation: String, browser: any SignInBrowser) async {
        guard state != .working else { return }
        state = .working
        do {
            let (start, returnTo) = try await core.beginSignIn(region: region, organisation: organisation)
            let answer = try await post(start, proof: nil)
            let address = try await core.signInPage(answer: answer.body, now: unixNow())
            guard let page = URL(string: address), let redirect = URL(string: returnTo) else { throw MobileError.Internal }
            let back = try await browser.open(page, until: redirect)
            let exchange = try await core.signInExchange(callback: back.absoluteString, now: unixNow())
            let first = try await post(exchange, proof: ProofKey.prove(exchange.url, nonce: nil), nonceIsAnswer: true)
            // The server names a nonce once, and wants it in the proof.
            if let nonce = first.nonce, !first.accepted {
                _ = try await post(exchange, proof: ProofKey.prove(exchange.url, nonce: nonce))
            }
            state = .done
        } catch {
            state = Self.outcome(error)
        }
        await core.endSignIn()
    }

    static func outcome(_ error: any Error) -> SignInState {
        switch error {
        case MobileError.Cancelled, MobileError.Stale: .cancelled
        case is URLError: .offline
        default: .closed
        }
    }

    private struct Answer {
        let accepted: Bool
        let body: Data
        let nonce: String?
    }

    private func post(_ request: SignInRequest, proof: String?, nonceIsAnswer: Bool = false) async throws -> Answer {
        guard let url = URL(string: request.url), url.scheme == "https" else { throw MobileError.Internal }
        var post = URLRequest(url: url)
        post.httpMethod = "POST"
        post.httpBody = request.body
        post.setValue("application/json", forHTTPHeaderField: "Content-Type")
        if let proof { post.setValue(proof, forHTTPHeaderField: "DPoP") }
        let (body, reply) = try await send(post)
        guard let response = reply as? HTTPURLResponse else { throw MobileError.Unsupported }
        let nonce = response.value(forHTTPHeaderField: "DPoP-Nonce")
        let accepted = response.statusCode == 200
        // The core refuses an answer that is too long.
        guard accepted || (nonceIsAnswer && nonce != nil) else { throw MobileError.Unsupported }
        return Answer(accepted: accepted, body: accepted ? body : Data(), nonce: nonce)
    }
}

private final class NoRedirects: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest
    ) async -> URLRequest? { nil }
}

/// The key that every request of this installation is proved with. It cannot be copied.
enum ProofKey {
    private static let tag = Data("dev.hamzalabs.maktab.proof".utf8)

    static func prove(_ url: String, nonce: String?) throws -> String {
        let key = try load() ?? create()
        guard let open = SecKeyCopyPublicKey(key), let point = SecKeyCopyExternalRepresentation(open, nil) as Data? else {
            throw MobileError.KeyLocked
        }
        return try prove(url, nonce: nonce, point: point) { input in
            guard let signature = SecKeyCreateSignature(key, .ecdsaSignatureMessageX962SHA256, input as CFData, nil) else {
                throw MobileError.KeyLocked
            }
            return signature as Data
        }
    }

    static func prove(_ url: String, nonce: String?, point: Data, sign: (Data) throws -> Data) throws -> String {
        let input = try proofInput(url: url, publicKey: point, nonce: nonce, nowUnix: unixNow())
        return try finishProof(input: input, signatureDer: sign(input))
    }

    private static func load() throws -> SecKey? {
        var found: CFTypeRef?
        let status = SecItemCopyMatching([
            kSecClass: kSecClassKey,
            kSecAttrApplicationTag: tag,
            kSecAttrKeyType: kSecAttrKeyTypeECSECPrimeRandom,
            kSecUseDataProtectionKeychain: true,
            kSecReturnRef: true,
        ] as [CFString: Any] as CFDictionary, &found)
        guard status == errSecSuccess, let key = found else {
            if status == errSecItemNotFound { return nil }
            throw MobileError.KeyLocked
        }
        return (key as! SecKey)
    }

    private static func create() throws -> SecKey {
        try DeviceKeys.create(tag: tag, flags: .privateKeyUsage, access: kSecAttrAccessibleWhenUnlockedThisDeviceOnly)
    }
}

/// Makes P-256 keys that stay in this device, in the Secure Enclave wherever there is one.
enum DeviceKeys {
    static func create(tag: Data, flags: SecAccessControlCreateFlags, access: CFString) throws -> SecKey {
        for enclave in [true, false] {
            // Only a key of the Secure Enclave may be told to be used for signing alone.
            let flags = enclave ? flags.union(.privateKeyUsage) : flags.subtracting(.privateKeyUsage)
            guard let control = SecAccessControlCreateWithFlags(nil, access, flags, nil) else { continue }
            var own: [CFString: Any] = [
                kSecAttrIsPermanent: true,
                kSecAttrApplicationTag: tag,
                kSecAttrAccessControl: control,
            ]
            own[kSecUseDataProtectionKeychain] = true
            var attributes: [CFString: Any] = [
                kSecAttrKeyType: kSecAttrKeyTypeECSECPrimeRandom,
                kSecAttrKeySizeInBits: 256,
                kSecUseDataProtectionKeychain: true,
                kSecPrivateKeyAttrs: own,
            ]
            if enclave { attributes[kSecAttrTokenID] = kSecAttrTokenIDSecureEnclave }
            if let key = SecKeyCreateRandomKey(attributes as CFDictionary, nil) { return key }
        }
        throw MobileError.KeyLocked
    }
}
