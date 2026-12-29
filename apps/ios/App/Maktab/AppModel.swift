import InboxKit
import MaktabKit
import MaktabMobile
import Observation
import UIKit
import VisionKit

/// Where the person is, and what is open.
@MainActor
@Observable
final class AppModel {
    let settings: AppSettings
    let core: CoreActor
    let signIn: SignIn
    @ObservationIgnored let browser = SystemBrowser()
    @ObservationIgnored private let shield: PrivacyShield

    private(set) var samples: [SampleDocument] = []
    private(set) var viewer: ViewerModel?
    private(set) var inbox: [ShareManifest] = []
    private(set) var busy = false
    var note: String?
    /// Opaque, so the system may keep it: which sample, or the random name of a private copy.
    private(set) var place = ""
    private(set) var title = ""

    @ObservationIgnored private var opening: Task<Void, Never>?

    var words: Words { Words(settings.language) }

    init() {
        let settings = AppSettings()
        let own = URL.applicationSupportDirectory.appending(path: "core")
        let core = CoreActor(CoreConfiguration(
            staging: own.appending(path: "staging"),
            state: own.appending(path: "state"),
            lowMemory: ProcessInfo.processInfo.physicalMemory < 3_500_000_000,
            region: settings.region,
            deviceKey: { SharedSecret.device.load(create: true) }
        ))
        self.settings = settings
        self.core = core
        signIn = SignIn(core: core)
        shield = PrivacyShield(settings: settings)
    }

    func loadSamples() async {
        do {
            samples = try await core.samples(arabic: settings.language.rtl)
        } catch {
            tell(error)
        }
    }

    func tell(_ error: any Error) {
        switch error {
        case let page as RefusedPage: note = words(.scanRefused, page.number)
        case let inbox as InboxError:
            note = switch inbox {
            case .damaged: words(.errorUnsupported)
            case .noKey: words(.errorKey)
            case .tooLarge: words(.errorBudget)
            case .unavailable, .storage, .cancelled: words(.errorPermission)
            }
        default: note = words(FailureCode(error))
        }
    }

    // MARK: Opening

    func open(_ sample: SampleDocument) {
        open(place: "sample:\(sample.engine.mark):\(sample.arabic)", title: sample.title) {
            .sample(engine: sample.engine, arabic: sample.arabic)
        }
    }

    /// A file that the person picked, or that another app sent.
    func open(_ file: URL) {
        open(title: file.lastPathComponent) { [core] in .staged(id: try await core.stage(file)) }
    }

    /// Something that the Share Extension left here. It goes from there once it is open.
    func open(_ item: ShareManifest) {
        open(title: name(of: item)) { [core] in
            let name = try await core.newStagedName()
            let target = core.staging.url(name)
            try await Task.detached { try Inbox.shared(createKey: true).open(item, to: target) }.value
            guard item.kind == .image else { return .staged(id: name) }
            // A picture becomes a page of its own.
            let staging = core.staging
            defer { try? FileManager.default.removeItem(at: target) }
            return .staged(id: try await core.scanPages(1) { _, page in staging.write(pictureAt: target, as: page) }.id)
        } done: { [weak self] in
            await self?.remove(item)
        }
    }

    func open(_ scan: VNDocumentCameraScan) {
        let pages = PaperPages(scan)
        open(title: words(.scan)) { [core] in
            let staging = core.staging
            let file = try await core.scanPages(pages.count) { index, name in
                let picture = await pages.picture(index)
                return autoreleasepool {
                    guard let bytes = picture.jpegData(compressionQuality: 0.82) else { return false }
                    return (try? bytes.write(to: staging.url(name), options: .completeFileProtection)) != nil
                }
            }
            return .staged(id: file.id)
        }
    }

    /// Open what was open when the system ended the app.
    func restore(place: String, title: String) {
        guard viewer == nil, opening == nil else { return }
        let parts = place.split(separator: ":").map(String.init)
        if parts.count == 3, parts[0] == "sample", let engine = EngineKind.every.first(where: { $0.mark == parts[1] }) {
            open(place: place, title: title) { .sample(engine: engine, arabic: parts[2] == "true") }
        } else if parts.count == 2, parts[0] == "staged" {
            open(place: place, title: title) { .staged(id: parts[1]) }
        }
    }

    func openShared(_ item: SharedDocument) {
        open(title: item.title, shared: item, source: { [signIn] in try await signIn.download(item) })
    }

    private func open(
        place: String? = nil,
        title: String,
        shared: SharedDocument? = nil,
        source: @escaping @MainActor () async throws -> DocumentSource,
        done: @escaping @MainActor () async -> Void = {}
    ) {
        goHome()
        busy = true
        opening = Task {
            var copy: String?
            do {
                let from = try await source()
                if case let .staged(id) = from { copy = id }
                let ext = (title as NSString).pathExtension.lowercased()
                let typed: DocumentSource
                if let copy, ["md", "txt", "tsv", "csv"].contains(ext) {
                    typed = .typed(id: copy, extension: ext)
                } else { typed = from }
                let document = try await core.open(typed, documentID: shared?.key)
                try Task.checkCancellation()
                viewer = ViewerModel(core: core, document: document, title: title, staged: copy, shared: shared, account: signIn)
                self.title = title
                self.place = place ?? copy.map { "staged:\($0)" } ?? ""
                await done()
            } catch {
                if let copy { await core.discard(copy) }
                if !(error is CancellationError) { tell(error) }
            }
            if !Task.isCancelled {
                busy = false
                opening = nil
            }
        }
    }

    /// Back to the first screen.
    func goHome() {
        opening?.cancel()
        opening = nil
        busy = false
        viewer?.close()
        viewer = nil
        place = ""
        title = ""
    }

    // MARK: Inbox

    func loadInbox() async {
        inbox = await Task.detached { () -> [ShareManifest] in
            guard let inbox = try? Inbox.shared(createKey: true) else { return [] }
            inbox.sweep()
            return inbox.waiting()
        }.value
    }

    func remove(_ item: ShareManifest) async {
        await Task.detached { () -> Void in _ = try? Inbox.shared(createKey: true).remove(item) }.value
        await loadInbox()
    }

    func name(of item: ShareManifest) -> String {
        switch item.kind {
        case .pdf: words(.inboxPdf)
        case .office: words(.inboxOffice)
        case .diagram: words(.inboxDiagram)
        case .image: words(.inboxImage)
        case .other: words(.inboxOther)
        }
    }
}

/// The pages that the camera of the system took. Only one of them is unpacked at a time.
@MainActor
private final class PaperPages {
    private let scan: VNDocumentCameraScan
    let count: Int

    init(_ scan: VNDocumentCameraScan) {
        self.scan = scan
        count = scan.pageCount
    }

    func picture(_ index: Int) -> UIImage { autoreleasepool { scan.imageOfPage(at: index) } }
}
