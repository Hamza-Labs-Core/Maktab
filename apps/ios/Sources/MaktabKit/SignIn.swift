import Foundation
import MaktabMobile
import Observation
import Security

public struct SharedDocument: Decodable, Identifiable, Sendable {
    public let id: UUID
    public let title: String
    public let owned: Bool
    public let envelope_id: UUID?
    public var key: String { id.uuidString.lowercased() }
}
private struct SharedList: Decodable { let documents: [SharedDocument] }

public enum SignInState: Sendable {
    case none, working, closed, cancelled, offline, done
}

/// The browser of the system. It returns the address that ended the sign-in, and throws
/// `MobileError.Cancelled` when the person closed it.
@MainActor
public protocol SignInBrowser: AnyObject {
    func open(_ page: URL, until redirect: URL) async throws -> URL
}

/// A healthy WELCOME can precede another request for the same checkpoint.
/// A new cursor or successful installation clears the stall count.
struct SyncBackoff {
    private(set) var pause = 1
    private(set) var installed = false
    private var cursor: (UInt32, UInt64)?
    private var stalls = 0

    mutating func healthy() { pause = 1 }
    mutating func retry() { pause = min(30, pause * 2) }

    mutating func recovery(_ epoch: UInt32, _ revision: UInt64) {
        let next = (epoch, revision)
        if cursor.map({ $0 != next }) ?? true {
            cursor = next
            installed = false
            stalls = 0
            healthy()
        }
    }

    mutating func completed() {
        installed = true
        stalls = 0
        healthy()
    }

    mutating func stalled() -> Bool {
        stalls += 1
        pause = max(pause, 1 << (stalls - 1))
        return stalls >= 5
    }
}

/// Sign in with the browser of the system (RFC 8252). The core makes the requests and checks
/// the answers. This class sends them and lets the Keychain sign the proof.
@MainActor
@Observable
public final class SignIn {
    public private(set) var state: SignInState = .none
    public private(set) var signedIn = SavedAccount.load() != nil
    public private(set) var documents: [SharedDocument] = []
    @ObservationIgnored private var rotation: Task<SavedAccount, Error>?
    @ObservationIgnored private let core: CoreActor
    private typealias Transport = @Sendable (URLRequest, Int?) async throws -> (Data, URLResponse)
    @ObservationIgnored private let send: Transport

    public typealias Sender = @Sendable (URLRequest) async throws -> (Data, URLResponse)

    /// `send` is only replaced in tests.
    public init(core: CoreActor, send: Sender? = nil) {
        self.core = core
        if let send {
            self.send = { request, _ in try await send(request) }
        } else {
            self.send = Self.sender()
        }
    }

    /// No cookies, no cache and no redirects: the answer comes from the home region or from nobody.
    private nonisolated static func sender() -> Transport {
        let options = URLSessionConfiguration.ephemeral
        options.httpCookieStorage = nil
        options.urlCache = nil
        options.timeoutIntervalForRequest = 15
        let session = URLSession(configuration: options)
        return { request, checkpointLimit in
            let (bytes, response) = try await session.bytes(for: request, delegate: NoRedirects())
            let path = request.url?.path ?? ""
            let checkpoint = path.hasSuffix("/checkpoint")
            let limit: Int
            if checkpoint {
                guard let checkpointLimit else { throw MobileError.PermissionLost }
                limit = min(checkpointLimit, 16 * 1024 * 1024)
            } else if path.hasSuffix("/recovery") {
                limit = 128 * 1024
            } else {
                limit = path.hasSuffix("/content") ? 64 * 1024 * 1024 : 2 * 1024 * 1024
            }
            // A nonce challenge or access denial is decided by its headers.
            // Its error body must not mask that status as a stale checkpoint.
            if let http = response as? HTTPURLResponse, !(200...299).contains(http.statusCode) {
                bytes.task.cancel()
                return (Data(), response)
            }
            do {
                let data = try await Self.readBody(
                    bytes, expected: response.expectedContentLength, limit: limit, checkpoint: checkpoint
                )
                return (data, response)
            } catch {
                bytes.task.cancel()
                throw error
            }
        }
    }

    nonisolated static func readBody<Bytes: AsyncSequence>(
        _ bytes: Bytes, expected: Int64, limit: Int, checkpoint: Bool
    ) async throws -> Data where Bytes.Element == UInt8 {
        let overflow: MobileError = checkpoint ? .Stale : .BudgetExceeded
        guard expected <= Int64(limit) else { throw overflow }
        var data = Data()
        for try await byte in bytes {
            guard data.count < limit else { throw overflow }
            data.append(byte)
        }
        return data
    }

    public func begin(region: String, organisation: String, browser: any SignInBrowser) async {
        guard !signedIn, state != .working else { return }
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
            var reply = first
            if let nonce = first.nonce, !first.accepted {
                reply = try await post(exchange, proof: ProofKey.prove(exchange.url, nonce: nonce))
            }
            let saved = SavedAccount(home: region, issued: unixNow(), response: reply.body)
            _ = try saved.id()
            try saved.save()
            try await core.select(saved)
            signedIn = true
            state = .done
        } catch {
            state = Self.outcome(error)
        }
        await core.endSignIn()
    }

    private func proved(_ request: SignInRequest, access: String?, once: String? = nil) async throws -> Data {
        let proof = try ProofKey.prove(request.url, nonce: nil, access: access)
        let first = try await post(request, proof: proof, nonceIsAnswer: true, access: access, once: once)
        if first.accepted { return first.body }
        let next = try ProofKey.prove(request.url, nonce: first.nonce, access: access)
        return try await post(request, proof: next, access: access, once: once).body
    }

    private func current() async throws -> SavedAccount {
        if let rotation { return try await rotation.value }
        guard let saved = SavedAccount.load() else { throw MobileError.KeyLocked }
        let old = try saved.session()
        if old.expiresUnix > unixNow() + 30 { return saved }
        let task = Task { @MainActor in
            let body = try JSONEncoder().encode(["refresh_token": old.refresh])
            let url = try regionalOrigin(region: saved.home) + "/auth/native/refresh"
            let reply = try await proved(SignInRequest(url: url, body: body, proof: true), access: nil)
            let next = SavedAccount(home: saved.home, issued: unixNow(), response: reply)
            guard try next.id() == saved.id(), signedIn else { throw MobileError.Stale }
            try next.save()
            return next
        }
        rotation = task
        defer { rotation = nil }
        return try await task.value
    }

    func resource(_ path: String, body: Data = Data("{}".utf8), once: String? = nil) async throws -> Data {
        let account = try await current()
        let url = try regionalOrigin(region: account.home) + path
        let request = SignInRequest(url: url, body: body, proof: true)
        return try await proved(request, access: account.session().access, once: once)
    }

    public func download(_ item: SharedDocument) async throws -> DocumentSource {
        let bytes = try await resource("/v1/mobile/documents/" + item.key + "/content")
        return try await core.stageShared(bytes)
    }

    public func reload() async {
        guard signedIn else { return }
        do {
            let bytes = try await resource("/v1/mobile/shared")
            guard signedIn, bytes.count <= 1024 * 1024 else { throw MobileError.Stale }
            documents = try JSONDecoder().decode(SharedList.self, from: bytes).documents
        } catch { state = Self.outcome(error) }
        if let data = try? await resource("/v1/sign/trust-list") { try? await core.trust(data) }
    }

    public func logout() async {
        _ = try? await resource("/auth/native/logout")
        do {
            try SavedAccount.clear()
            signedIn = false
            documents = []
            try await core.select(nil)
            state = .none
        } catch { state = .closed }
    }

    func sync(_ document: UInt64, item: SharedDocument) async {
        var backoff = SyncBackoff()
        while !Task.isCancelled && signedIn {
            do {
                // drive closes the transport before returning. Keep the SDK barrier
                // intact until installation, including any edits made during the GET.
                guard let (host, plan) = try await drive(document, item: item, backoff: &backoff) else {
                    await core.disconnect(document)
                    return
                }
                backoff.recovery(plan.epoch, plan.revision)
                if backoff.installed { throw MobileError.Stale }
                var replies: [Data] = []
                for query in plan.queries {
                    replies.append(try await fetch(host: host, path: plan.recoveryPath, body: query, limit: 128 * 1024))
                }
                let bytes = try await fetch(host: host, path: plan.checkpointPath, body: nil, limit: Int(plan.limit))
                try Task.checkCancellation()
                guard signedIn else { throw MobileError.PermissionLost }
                try await core.applyCheckpoint(document, host: host, ticket: plan.ticket, replies: replies, bytes: bytes)
                backoff.completed()
            } catch MobileError.Stale {
                if backoff.stalled() {
                    await core.disconnect(document)
                    return
                }
            } catch {
                switch error {
                case MobileError.PermissionLost, MobileError.Unsupported, MobileError.BudgetExceeded, MobileError.KeyLocked:
                    await core.disconnect(document)
                    return
                default: break
                }
            }
            await core.disconnect(document)
            if Task.isCancelled { return }
            try? await Task.sleep(for: .seconds(backoff.pause))
            backoff.retry()
        }
    }

    private func fetch(host: String, path: String, body: Data?, limit: Int) async throws -> Data {
        let account = try await current()
        let origin = try regionalOrigin(region: account.home)
        guard signedIn, origin == "https://" + host, let url = URL(string: origin + path) else {
            throw MobileError.PermissionLost
        }
        let access = try account.session().access
        var nonce: String?
        for _ in 0..<2 {
            try Task.checkCancellation()
            var request = URLRequest(url: url)
            request.httpMethod = body == nil ? "GET" : "POST"
            request.httpBody = body
            if body != nil { request.setValue("application/json", forHTTPHeaderField: "Content-Type") }
            request.setValue("DPoP " + access, forHTTPHeaderField: "Authorization")
            let proof = try ProofKey.prove(url.absoluteString, nonce: nonce, access: access, get: body == nil)
            request.setValue(proof, forHTTPHeaderField: "DPoP")
            let (data, reply) = try await send(request, body == nil ? limit : nil)
            guard let response = reply as? HTTPURLResponse, response.url == url else { throw MobileError.PermissionLost }
            if nonce == nil, [400, 401].contains(response.statusCode),
               let challenge = response.value(forHTTPHeaderField: "DPoP-Nonce") {
                nonce = challenge
                continue
            }
            if response.statusCode == 409 { throw MobileError.Stale }
            try syncHttpStatus(status: UInt16(clamping: response.statusCode))
            guard body != nil || response.mimeType == "application/octet-stream" else { throw MobileError.PermissionLost }
            if body == nil && data.count > limit { throw MobileError.Stale }
            guard data.count <= limit else { throw MobileError.BudgetExceeded }
            return data
        }
        throw MobileError.PermissionLost
    }

    private func drive(_ document: UInt64, item: SharedDocument, backoff: inout SyncBackoff) async throws -> (String, SyncRecovery)? {
        let saved = try await current()
        let url = try regionalOrigin(region: saved.home) + "/v1/mobile/documents/" + item.key + "/sync"
        let access = try saved.session().access
        guard let target = URL(string: "wss:" + url.dropFirst(6)), let host = target.host else { throw MobileError.Unsupported }
        let hello = try await core.connect(document, host: host)
        var request = URLRequest(url: target)
        request.setValue("maktab.collab.v1", forHTTPHeaderField: "Sec-WebSocket-Protocol")
        request.setValue("DPoP " + access, forHTTPHeaderField: "Authorization")
        request.setValue(try ProofKey.prove(url, nonce: nil, access: access, get: true), forHTTPHeaderField: "DPoP")
        let config = URLSessionConfiguration.ephemeral
        config.httpCookieStorage = nil
        let transport = URLSession(configuration: config, delegate: NoRedirects(), delegateQueue: nil)
        let socket = transport.webSocketTask(with: request)
        socket.maximumMessageSize = 8 * 1024 * 1024
        defer { transport.invalidateAndCancel() }
        socket.resume()
        func checkSocket() throws {
            if let status = (socket.response as? HTTPURLResponse)?.statusCode, status != 101 {
                try syncHttpStatus(status: UInt16(clamping: status))
            }
            if [1008, 4401, 4403].contains(socket.closeCode.rawValue) { throw MobileError.PermissionLost }
        }
        do { try await socket.send(.data(hello)) }
        catch { try checkSocket(); throw error }
        let events = AsyncStream<Data?>.makeStream(bufferingPolicy: .bufferingOldest(8))
        let reader = Task {
            defer { events.continuation.finish() }
            while !Task.isCancelled {
                guard case let .data(data) = try? await socket.receive() else { return }
                guard case .enqueued = events.continuation.yield(data) else { return }
            }
        }
        let timer = Task {
            while !Task.isCancelled {
                try await Task.sleep(for: .milliseconds(500))
                events.continuation.yield(nil)
            }
        }
        defer {
            reader.cancel()
            timer.cancel()
            socket.cancel(with: .normalClosure, reason: nil)
        }
        for await frame in events.stream {
            guard signedIn, !Task.isCancelled else { return nil }
            let step = try await core.step(document, frame: frame)
            if let plan = step.recovery { return (host, plan) }
            for bytes in step.send {
                do { try await socket.send(.data(bytes)) }
                catch { try checkSocket(); throw error }
            }
            if step.close && !step.retry { return nil }
            if step.retry { throw MobileError.Offline }
            if frame != nil { backoff.healthy() }
        }
        try checkSocket()
        throw MobileError.Offline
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

    private func post(_ request: SignInRequest, proof: String?, nonceIsAnswer: Bool = false, access: String? = nil, once: String? = nil) async throws -> Answer {
        guard let url = URL(string: request.url), url.scheme == "https" else { throw MobileError.Internal }
        var post = URLRequest(url: url)
        post.httpMethod = "POST"
        post.httpBody = request.body
        post.setValue("application/json", forHTTPHeaderField: "Content-Type")
        if let proof { post.setValue(proof, forHTTPHeaderField: "DPoP") }
        if let access { post.setValue("DPoP " + access, forHTTPHeaderField: "Authorization") }
        if let once { post.setValue(once, forHTTPHeaderField: "Idempotency-Key") }
        let (body, reply) = try await send(post, nil)
        guard let response = reply as? HTTPURLResponse else { throw MobileError.Unsupported }
        let nonce = response.value(forHTTPHeaderField: "DPoP-Nonce")
        let accepted = (200...299).contains(response.statusCode)
        // The core refuses an answer that is too long.
        guard accepted || (nonceIsAnswer && nonce != nil) else {
            if request.url.hasSuffix("/auth/native/refresh") {
                try syncHttpStatus(status: UInt16(clamping: response.statusCode))
            }
            throw MobileError.Unsupported
        }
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

    static func prove(_ url: String, nonce: String?, access: String? = nil, get: Bool = false) throws -> String {
        let key = try load() ?? create()
        guard let open = SecKeyCopyPublicKey(key), let point = SecKeyCopyExternalRepresentation(open, nil) as Data? else {
            throw MobileError.KeyLocked
        }
        return try prove(url, nonce: nonce, point: point, access: access, get: get) { input in
            guard let signature = SecKeyCreateSignature(key, .ecdsaSignatureMessageX962SHA256, input as CFData, nil) else {
                throw MobileError.KeyLocked
            }
            return signature as Data
        }
    }

    static func prove(_ url: String, nonce: String?, point: Data, access: String? = nil, get: Bool = false, sign: (Data) throws -> Data) throws -> String {
        let input = try resourceProof(url: url, publicKey: point, nonce: nonce, nowUnix: unixNow(), access: access, get: get)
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
