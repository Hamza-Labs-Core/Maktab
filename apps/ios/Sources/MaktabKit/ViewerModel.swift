import CoreGraphics
import Foundation
import MaktabMobile
import Observation

/// What the view shows now: a zoom and the visible part of each page, the middle one first.
public struct Wish: Equatable, Sendable {
    public let zoomMilli: UInt32
    public let regions: [PageRegion]

    public init(zoomMilli: UInt32, regions: [PageRegion]) {
        self.zoomMilli = zoomMilli
        self.regions = regions
    }
}

/// One open document. The core draws, this class asks for the tiles of the view and keeps the
/// pictures that the screen needs.
@MainActor
@Observable
public final class ViewerModel: Identifiable {
    /// The share of the 180 MiB that belongs to pictures on the screen.
    static let surfaceBytes = 24 * 1024 * 1024
    static let blockCount: UInt32 = 60
    static let mostBlocks = 2000

    public let title: String
    public let shared: SharedDocument?
    @ObservationIgnored private let account: SignIn?
    @ObservationIgnored private var syncTask: Task<Void, Never>?
    public private(set) var info: DocumentInfo
    public private(set) var failure: FailureCode?
    public private(set) var save: SaveReport?
    public private(set) var signatures: SignatureSummary?
    public private(set) var strokes: [PlacedStroke] = []
    /// What can be taken back, and done again.
    public private(set) var history = EditHistory(canUndo: false, canRedo: false)
    /// Goes up with every change that was made here, so a sheet reads the document again.
    public private(set) var changes = 0

    /// Called when there is something new to draw.
    @ObservationIgnored public var onFrame: () -> Void = {}
    @ObservationIgnored public let tiles = TileStore<CGImage>(limit: ViewerModel.surfaceBytes)
    /// Show pages dark. Files, copies and prints keep their real colours.
    @ObservationIgnored public var darkPages = false {
        didSet {
            guard darkPages != oldValue else { return }
            tiles.clear()
            wake()
            onFrame()
        }
    }

    @ObservationIgnored private let core: CoreActor
    @ObservationIgnored private let document: UInt64
    /// The staged copy behind it, which goes when the document is closed.
    @ObservationIgnored private let staged: String?
    @ObservationIgnored private var wish: Wish?
    @ObservationIgnored private var following: Task<Void, Never>?
    @ObservationIgnored private var resting: Task<Void, Never>?
    /// The last stroke that is being written down.
    @ObservationIgnored private var keeping: Task<Void, Never>?
    /// Strokes that the core does not know yet.
    @ObservationIgnored private var unsaved = Set<String>()

    public init(core: CoreActor, document: OpenDocument, title: String, staged: String?, shared: SharedDocument? = nil, account: SignIn? = nil) {
        self.shared = shared
        self.account = account
        self.core = core
        self.document = document.id
        self.title = title
        self.staged = staged
        info = document.info
        if let shared, let account {
            syncTask = Task { await account.sync(document.id, item: shared) }
        }
        following = Task { [weak self] in await self?.followView() }
        Task { [weak self] in await self?.loadExtras() }
    }

    private func loadExtras() async {
        save = try? await core.saved(document)
        let kept = (try? await core.strokes(document)) ?? []
        // Somebody may already have written meanwhile.
        strokes = kept + strokes.filter { new in !kept.contains { $0.id == new.id } }
        if info.engine == .wathaeq { signatures = try? await core.signatures(document, now: unixNow()) }
        onFrame()
    }

    public func show(_ next: Wish) {
        guard next != wish else { return }
        wish = next
        wake()
    }

    // MARK: Tiles

    private func followView() async {
        var current: Wish?
        var generation: UInt64 = 0
        var failed = Set<TileKey>()
        while !Task.isCancelled {
            if wish != current {
                current = wish
                generation += 1
                failed = []
            }
            do {
                let plan = try await ask(current, generation: generation, failed: failed)
                let events = try await core.events(document, wait: plan == nil ? 0 : 20)
                // Closed meanwhile. The tiles go back with the events.
                if Task.isCancelled { return }
                for event in events { take(event, plan: plan ?? [:], failed: &failed) }
                if plan == nil, events.isEmpty, wish == current { await rest() }
            } catch MobileError.Stale {
                // The page is gone, or the view is of the time before an edit.
                guard let now = try? await core.info(document) else { return }
                info = now
                current = nil
                await rest()
            } catch MobileError.Cancelled {
                return
            } catch {
                failure = FailureCode(error)
                return
            }
        }
    }

    /// Ask for the first page that misses tiles. Nil when nothing is missing.
    private func ask(_ wish: Wish?, generation: UInt64, failed: Set<TileKey>) async throws -> [TileKey: PlannedTile]? {
        guard let wish else { return nil }
        for region in wish.regions {
            let surface = UInt32(region.page)
            let held = Set(tiles.held(surface, zoom: wish.zoomMilli)).union(failed)
            let plan = try await core.plan(document, Viewport(
                surface: surface,
                zoomMilli: wish.zoomMilli,
                x: UInt32(region.x),
                y: UInt32(region.y),
                width: UInt32(region.width),
                height: UInt32(region.height),
                generation: generation,
                prefetch: false,
                held: Array(held)
            ))
            if plan.tiles.contains(where: { !held.contains($0.tile) }) {
                return Dictionary(plan.tiles.map { ($0.tile, $0) }) { first, _ in first }
            }
            tiles.settle(surface, zoom: wish.zoomMilli)
        }
        return nil
    }

    private func take(_ event: CoreEvent, plan: [TileKey: PlannedTile], failed: inout Set<TileKey>) {
        switch event {
        case let .tile(key, lease):
            // A tile of the view before. Letting go of it gives it back.
            guard let place = plan[key] else { return }
            guard let picture = darkPages ? TileProvider.darkImage(lease) : TileProvider.image(lease) else {
                failed.insert(key)
                return
            }
            let pages = wish?.regions.map { UInt32($0.page) } ?? []
            let needed = pages.flatMap { tiles.held($0, zoom: key.zoomMilli) }
            tiles.put(place, picture, bytes: lease.byteCount, needed: Set(needed).union(plan.keys))
        case let .failed(key):
            failed.insert(key)
        case let .changed(now, redraw):
            info = now
            if redraw { tiles.clear() }
        }
        onFrame()
    }

    /// Wait for the next view, and look now and then whether more pages are laid out.
    private func rest() async {
        let time = Duration.milliseconds(info.complete ? 1000 : 120)
        let pause = Task { () -> Void in try? await Task.sleep(for: time) }
        resting = pause
        await withTaskCancellationHandler { await pause.value } onCancel: { pause.cancel() }
        resting = nil
    }

    private func wake() { resting?.cancel() }

    // MARK: Text

    /// The paragraphs or cells that can be changed.
    public func blocks() async throws -> [EditBlock] {
        var all: [EditBlock] = []
        while all.count < Self.mostBlocks {
            let more = try await core.blocks(document, first: UInt32(all.count), limit: Self.blockCount)
            all += more
            if more.count < Int(Self.blockCount) { break }
        }
        return all
    }

    /// Save one edit. The answer has the text as the document keeps it.
    public func edit(_ block: EditBlock, _ pending: TextInput.Pending) async throws -> EditBlock {
        let receipt = try await core.edit(document, block, pending.change, ime: pending.ime)
        save = receipt.save
        if let now = try? await core.history(document) { history = now }
        changes += 1
        wake()
        return receipt.block
    }

    /// A paragraph or a cell as it is now.
    public func block(_ target: EditTarget) async throws -> EditBlock { try await core.block(document, target) }

    // MARK: Everything else that can be changed

    /// Do `command` on the document as it is now. False when it changes nothing.
    @discardableResult
    public func change(_ command: StudioCommand) async throws -> Bool {
        try await receive { [core, document] in try await core.change(document, command) }
    }

    /// The same for a sheet that is closing and cannot wait.
    public func changeLater(_ command: StudioCommand, refused: @escaping @MainActor (any Error) -> Void) {
        Task {
            do { try await change(command) } catch { refused(error) }
        }
    }

    public func undoEdit() async throws {
        try await receive { [core, document] in try await core.undoEdit(document) }
    }

    public func redoEdit() async throws {
        try await receive { [core, document] in try await core.redoEdit(document) }
    }

    @discardableResult
    private func receive(_ work: @Sendable () async throws -> StudioReceipt) async throws -> Bool {
        let receipt: StudioReceipt
        do {
            receipt = try await work()
        } catch {
            // It may have forgotten what can be taken back.
            if let now = try? await core.history(document) { history = now }
            throw error
        }
        save = receipt.save
        history = receipt.history
        guard receipt.changed else { return false }
        // Strokes go with their slides.
        if info.engine == .shara2e7, let kept = try? await core.strokes(document) {
            strokes = kept + strokes.filter { stroke in unsaved.contains(stroke.id) && !kept.contains { $0.id == stroke.id } }
        }
        changes += 1
        wake()
        onFrame()
        return true
    }

    public func look(block: UInt32, start: UInt32, end: UInt32) async throws -> TextLook {
        try await core.look(document, block: block, start: start, end: end)
    }

    public func objects(slide: Int) async throws -> [SlideObject] { try await core.objects(document, slide: UInt32(slide)) }
    public func layers(page: Int) async throws -> [LayerInfo] { try await core.layers(document, page: UInt32(page)) }
    public func form() async throws -> FormInfo { try await core.form(document) }

    /// What keeps a field from taking `text`, if anything does.
    public func check(field: UInt32, text: String) async throws -> FieldIssue? {
        try await core.check(document, field: field, text: text)
    }

    // MARK: Pen

    /// Keep a stroke. It stays on the screen while it is written down.
    public func keep(_ stroke: InkStroke, page: Int, refused: @escaping @MainActor (any Error) -> Void) {
        let placed = PlacedStroke(id: UUID().uuidString.lowercased(), surface: UInt32(page), stroke: stroke)
        strokes.append(placed)
        unsaved.insert(placed.id)
        onFrame()
        let before = keeping
        keeping = Task {
            await before?.value
            defer { unsaved.remove(placed.id) }
            do {
                save = try await core.keep(document, stroke: placed)
            } catch {
                strokes.removeAll { $0.id == placed.id }
                onFrame()
                refused(error)
            }
        }
    }

    public func undoStroke() async {
        // The core must know a stroke before it can take it back.
        await keeping?.value
        guard let last = strokes.last, let report = try? await core.takeBack(document, stroke: last.id) else { return }
        save = report
        strokes.removeAll { $0.id == last.id }
        onFrame()
    }

    // MARK: Files and approvals

    /// A copy with every change, under a name to offer. Also how many pen strokes this kind of
    /// file could not hold.
    public func export(suffix: String? = nil) async throws -> (file: URL, inkLeftOut: Int) {
        let made = try await core.export(document, suffix: suffix)
        let name = (title as NSString).deletingPathExtension
        return (try core.staging.offer(made.id, title: name, extension: suffix ?? info.fileExtension), Int(made.inkLeftOut))
    }

    /// Only a shared envelope goes to the regional approval service. A local
    /// check binds the device signature to this exact PDF without a network call.
    public func tryApproval(region: String, sign: @MainActor (Data) async throws -> Approval) async throws {
        let fingerprint = try await core.fingerprint(document)
        let request: ApprovalRequest
        if let envelope = shared?.envelope_id?.uuidString.lowercased() {
            guard let account else { throw MobileError.KeyLocked }
            let body = try await account.resource("/v1/sign/envelopes/" + envelope + "/challenge")
            request = try decodeApproval(body: body, envelope: envelope, region: region, nowUnix: unixNow())
        } else {
            request = ApprovalRequest(
                envelopeId: UUID().uuidString.lowercased(),
                recipientId: UUID().uuidString.lowercased(),
                revision: 1,
                documentSha256: fingerprint,
                nonce: Data((0..<32).map { _ in UInt8.random(in: .min ... .max) }),
                region: region,
                expiresUnix: unixNow() + 300
            )
        }
        let message = try await core.approval(document, request, now: unixNow())
        let approval = try await sign(message)
        try checkApproval(
            request: request,
            nowUnix: unixNow(),
            publicKey: approval.publicKey,
            signatureDer: approval.signatureDer
        )
        if let envelope = shared?.envelope_id?.uuidString.lowercased() {
            guard let account else { throw MobileError.KeyLocked }
            let submission = try approvalSubmission(request: request, nowUnix: unixNow(), publicKey: approval.publicKey, signatureDer: approval.signatureDer)
            _ = try await account.resource("/v1/sign/envelopes/" + envelope + "/approve", body: submission.body, once: submission.idempotency)
        }
    }

    /// Everything goes once the last call into the core has come back.
    public func close() {
        onFrame = {}
        syncTask?.cancel()
        following?.cancel()
        wake()
        tiles.clear()
        let last = following
        Task { [core, document, staged] in
            await last?.value
            await core.close(document)
            if let staged { await core.discard(staged) }
        }
    }
}

/// An approval: the signature, and the public key that checks it.
public struct Approval: Sendable {
    public let signatureDer: Data
    public let publicKey: Data

    public init(signatureDer: Data, publicKey: Data) {
        self.signatureDer = signatureDer
        self.publicKey = publicKey
    }
}

extension EngineKind {
    public static let every: [EngineKind] = [.nosos, .jadawel, .shara2e7, .wathaeq, .rosoom]

    public var fileExtension: String {
        switch self {
        case .wathaeq: "pdf"
        case .nosos: "docx"
        case .jadawel: "xlsx"
        case .shara2e7: "pptx"
        case .rosoom: "drawio"
        }
    }

    /// The name of the picture of the app that this kind belongs to.
    public var mark: String {
        switch self {
        case .wathaeq: "mark-wathaeq"
        case .nosos: "mark-nosos"
        case .jadawel: "mark-jadawel"
        case .shara2e7: "mark-shara2e7"
        case .rosoom: "mark-rosoom"
        }
    }
}
