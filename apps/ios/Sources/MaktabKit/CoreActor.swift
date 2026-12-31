import Dispatch
import Foundation
import MaktabMobile

/// What the core needs before its first use.
public struct CoreConfiguration: Sendable {
    public let staging: URL
    public let state: URL
    public let lowMemory: Bool
    public let region: String
    /// Asked once, away from the main thread. Without a key documents can be read, not changed.
    public let deviceKey: @Sendable () -> Data?

    public init(staging: URL, state: URL, lowMemory: Bool, region: String, deviceKey: @escaping @Sendable () -> Data?) {
        self.staging = staging
        self.state = state
        self.lowMemory = lowMemory
        self.region = region
        self.deviceKey = deviceKey
    }
}

/// An open document. The object of Rust stays with the core, and this names it.
public struct OpenDocument: Equatable, Sendable {
    public let id: UInt64
    public let info: DocumentInfo
}

/// Something that happened in a document.
public enum CoreEvent: Sendable {
    case tile(TileKey, PixelLease)
    /// The core gave this tile up, so it is not asked for again.
    case failed(TileKey)
    case changed(DocumentInfo, redraw: Bool)
}

/// The only owner of the objects of Rust. They are used one call after the other on a queue of
/// their own, and only values that may go to any thread come back.
public actor CoreActor {
    private let queue = DispatchSerialQueue(label: "dev.hamzalabs.maktab.core", qos: .userInitiated)
    public nonisolated var unownedExecutor: UnownedSerialExecutor { queue.asUnownedSerialExecutor() }

    private let configuration: CoreConfiguration
    public nonisolated let staging: Staging
    private var account = SavedAccount.load()
    private var started: MobileRuntime?
    private var sessions: [UInt64: MobileSession] = [:]
    private var scan: ScanSession?
    private var attempt: SignInAttempt?

    public init(_ configuration: CoreConfiguration) {
        self.configuration = configuration
        staging = Staging(folder: configuration.staging)
    }

    private func runtime() throws -> MobileRuntime {
        if let started { return started }
        try staging.prepare()
        let runtime = try MobileRuntime(config: RuntimeConfig(
            stagingDir: configuration.staging.path,
            stateDir: configuration.state.path,
            deviceKey: configuration.deviceKey(),
            lowMemory: configuration.lowMemory,
            region: account?.home ?? configuration.region,
            accountId: try account?.id(),
            trustListKey: nil
        ))
        Staging.keepOutOfBackups(configuration.state)
        started = runtime
        return runtime
    }

    private func opened(_ id: UInt64) throws -> MobileSession {
        guard let session = sessions[id] else { throw MobileError.Stale }
        return session
    }

    // MARK: Documents

    public func samples(arabic: Bool) throws -> [SampleDocument] { try runtime().samples(arabic: arabic) }

    func select(_ saved: SavedAccount?) throws {
        if (account?.home ?? configuration.region) != (saved?.home ?? configuration.region) {
            guard sessions.isEmpty else { throw MobileError.Stale }
            started?.shutdown()
            started = nil
        }
        account = saved
        try started?.selectAccount(accountId: saved?.id())
    }

    func trust(_ body: Data) throws { try runtime().loadTrustList(body: body, nowUnix: unixNow()) }

    public func stageShared(_ bytes: Data) throws -> DocumentSource {
        guard bytes.count <= 64 * 1024 * 1024 else { throw MobileError.BudgetExceeded }
        let name = try runtime().newStagedName()
        try bytes.write(to: staging.url(name), options: [.withoutOverwriting, .completeFileProtection])
        return .staged(id: name)
    }

    func connect(_ id: UInt64, host: String) throws -> Data {
        try opened(id).syncConnect(host: host, nowMs: UInt64(Date().timeIntervalSince1970 * 1000))
    }

    func step(_ id: UInt64, frame: Data?) throws -> SyncStep {
        let time = UInt64(Date().timeIntervalSince1970 * 1000)
        if let frame { return try opened(id).syncReceive(frame: frame, nowMs: time) }
        return try opened(id).syncTick(nowMs: time)
    }

    func applyCheckpoint(_ id: UInt64, host: String, ticket: UInt64, replies: [Data], bytes: Data) throws {
        try opened(id).syncApplyCheckpoint(
            host: host, ticket: ticket, replies: replies, bytes: bytes, nowMs: UInt64(Date().timeIntervalSince1970 * 1000)
        )
    }

    func disconnect(_ id: UInt64) { try? opened(id).syncDisconnect() }

    public func open(_ source: DocumentSource, documentID: String? = nil) throws -> OpenDocument {
        let session = try runtime().openDocument(source: source, documentId: documentID)
        let id = session.id()
        sessions[id] = session
        return OpenDocument(id: id, info: session.info())
    }

    public func close(_ id: UInt64) {
        sessions.removeValue(forKey: id)?.shutdown()
    }

    public func info(_ id: UInt64) throws -> DocumentInfo { try opened(id).info() }

    /// Ask for the tiles of a view. It replaces every request of the view before.
    public func plan(_ id: UInt64, _ viewport: Viewport) throws -> ViewportPlan {
        try opened(id).requestViewport(viewport: viewport)
    }

    /// What is ready, after waiting for the first of it no longer than `milliseconds`.
    public func events(_ id: UInt64, wait milliseconds: UInt32) throws -> [CoreEvent] {
        let session = try opened(id)
        return try session.pollEvents(max: 16, waitMs: milliseconds).compactMap { event -> CoreEvent? in
            switch event {
            case let .tileReady(_, tile, _, ticket, _, _, _):
                guard let lease = try? PixelLease(session: id, ticket: ticket) else { return .failed(tile) }
                return .tile(tile, lease)
            case let .tileFailed(_, tile, _, error):
                return error == .cancelled || error == .stale ? nil : .failed(tile)
            case let .documentChanged(_, _, _, redraw):
                return .changed(session.info(), redraw: redraw)
            }
        }
    }

    // MARK: Text

    public func blocks(_ id: UInt64, first: UInt32, limit: UInt32) throws -> [EditBlock] {
        try opened(id).editBlocks(first: first, limit: limit)
    }

    public func edit(_ id: UInt64, _ block: EditBlock, _ change: TextChange, ime: Bool) throws -> EditReceipt {
        let session = try opened(id)
        return try session.applyEdit(edit: EditRequest(
            target: block.target,
            baseRevision: session.info().revision,
            startUtf16: change.startUtf16,
            endUtf16: change.endUtf16,
            text: change.text,
            ime: ime
        ))
    }

    public func block(_ id: UInt64, _ target: EditTarget) throws -> EditBlock { try opened(id).editBlock(target: target) }

    // MARK: Everything else that can be changed

    /// Do `command` on the document as it is now.
    public func change(_ id: UInt64, _ command: StudioCommand) throws -> StudioReceipt {
        let session = try opened(id)
        return try session.applyStudio(command: command, baseRevision: session.info().revision)
    }

    public func undoEdit(_ id: UInt64) throws -> StudioReceipt { try opened(id).undoEdit() }
    public func redoEdit(_ id: UInt64) throws -> StudioReceipt { try opened(id).redoEdit() }
    public func history(_ id: UInt64) throws -> EditHistory { try opened(id).editHistory() }

    /// How a paragraph looks, or the part of it from `start` to `end`.
    public func look(_ id: UInt64, block: UInt32, start: UInt32, end: UInt32) throws -> TextLook {
        try opened(id).textLook(block: block, startUtf16: start, endUtf16: end)
    }

    public func objects(_ id: UInt64, slide: UInt32) throws -> [SlideObject] { try opened(id).slideObjects(slide: slide) }
    public func layers(_ id: UInt64, page: UInt32) throws -> [LayerInfo] { try opened(id).layers(page: page) }
    public func form(_ id: UInt64) throws -> FormInfo { try opened(id).formFields() }

    /// What keeps a field from taking `text`, if anything does.
    public func check(_ id: UInt64, field: UInt32, text: String) throws -> FieldIssue? {
        try opened(id).checkField(field: field, text: text)
    }

    // MARK: Pen and copies

    public func keep(_ id: UInt64, stroke: PlacedStroke) throws -> SaveReport {
        try opened(id).commitInkStroke(surface: stroke.surface, opId: stroke.id, stroke: stroke.stroke)
    }

    public func takeBack(_ id: UInt64, stroke: String) throws -> SaveReport {
        try opened(id).undoInkStroke(opId: stroke)
    }

    public func strokes(_ id: UInt64) throws -> [PlacedStroke] {
        let session = try opened(id)
        return try session.info().surfaces.indices.flatMap { try session.inkStrokes(surface: UInt32($0)) }
    }

    public func saved(_ id: UInt64) throws -> SaveReport? { try opened(id).saveReport() }

    public func export(_ id: UInt64, suffix: String? = nil) throws -> StagedFile {
        if let suffix { return try opened(id).exportAs(extension: suffix) }
        return try opened(id).exportDocument()
    }

    // MARK: Signatures

    public func signatures(_ id: UInt64, now: UInt64) throws -> SignatureSummary {
        try opened(id).verifySignatures(nowUnix: now)
    }

    public func fingerprint(_ id: UInt64) throws -> Data { try opened(id).fingerprint() }

    /// The bytes to sign for this very document, or an error when the request means another one.
    public func approval(_ id: UInt64, _ request: ApprovalRequest, now: UInt64) throws -> Data {
        try opened(id).prepareApproval(request: request, nowUnix: now)
    }

    // MARK: Staged files

    public func newStagedName() throws -> String { try runtime().newStagedName() }

    /// Copy a file into the private folder of the app and return the name of the copy.
    public func stage(_ file: URL) throws -> String {
        let name = try newStagedName()
        try staging.take(file, as: name)
        return name
    }

    public func discard(_ name: String) { try? runtime().discardStaged(id: name) }

    // MARK: Scanner

    public func beginScan() throws { scan = try runtime().beginScan() }

    public func appendPage(_ name: String) throws -> ScannedPage {
        guard let scan else { throw MobileError.Stale }
        return try scan.appendPage(id: name)
    }

    public func finishScan() throws -> StagedFile {
        guard let scan else { throw MobileError.Stale }
        self.scan = nil
        return try scan.finish()
    }

    public func cancelScan() {
        scan?.cancel()
        scan = nil
    }

    // MARK: Sign-in

    /// The first request, and the address that the browser comes back to.
    public func beginSignIn(region: String, organisation: String) throws -> (SignInRequest, redirect: String) {
        let next = try SignInAttempt(region: region, organisation: organisation)
        attempt = next
        return (next.startRequest(), next.redirectUri())
    }

    public func signInPage(answer: Data, now: UInt64) throws -> String {
        guard let attempt else { throw MobileError.Stale }
        return try attempt.acceptStart(response: answer, nowUnix: now)
    }

    public func signInExchange(callback: String, now: UInt64) throws -> SignInRequest {
        guard let attempt else { throw MobileError.Stale }
        return try attempt.acceptCallback(address: callback, nowUnix: now)
    }

    public func endSignIn() { attempt = nil }

    // MARK: Memory

    public func trim(_ level: TrimLevel) { started?.trimMemory(level: level) }

    public func budget() throws -> BudgetReport { try runtime().budget() }

    public func shutdown() {
        cancelScan()
        sessions.values.forEach { $0.shutdown() }
        sessions = [:]
        started?.shutdown()
        started = nil
    }
}

extension FailureCode {
    /// What a screen can say about any error of the core.
    public init(_ error: any Error) {
        self = switch error as? MobileError {
        case .Unsupported: .unsupported
        case .PermissionLost: .permissionLost
        case .BudgetExceeded: .budgetExceeded
        case .Partial: .partial
        case .Stale: .stale
        case .Cancelled: .cancelled
        case .KeyLocked: .keyLocked
        case .Offline: .offline
        case .Internal, nil: .internal
        }
    }
}

public func unixNow() -> UInt64 { UInt64(Date.now.timeIntervalSince1970) }
