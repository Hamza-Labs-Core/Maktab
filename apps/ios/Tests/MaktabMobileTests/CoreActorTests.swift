import CryptoKit
import Foundation
import MaktabMobile
import XCTest
@testable import MaktabKit

final class CoreActorTests: CoreTestCase {
    func testEveryEngineDrawsItsSampleInBothLanguages() async throws {
        XCTAssertEqual(pixelAbiVersion(), 1)
        for engine in EngineKind.every {
            for arabic in [false, true] {
                let (document, _, lease) = try await tile(engine, arabic: arabic)
                XCTAssertEqual(document.info.engine, engine)
                XCTAssertGreaterThan(lease.width, 0)
                await core.close(document.id)
                do {
                    _ = try await core.info(document.id)
                    XCTFail("a closed document answered")
                } catch MobileError.Stale {}
            }
        }
    }

    func testTheSamplesSpeakTheLanguageOfTheApp() async throws {
        let arabic = try await core.samples(arabic: true)
        XCTAssertEqual(Set(arabic.map(\.engine)), Set(EngineKind.every))
        for sample in arabic {
            XCTAssertTrue(sample.title.unicodeScalars.contains { (0x600...0x6FF).contains($0.value) }, sample.title)
        }
    }

    func testAnArabicEditIsKeptOnTheDevice() async throws {
        let document = try await core.open(.sample(engine: .nosos, arabic: true)).id
        let blocks = try await core.blocks(document, first: 0, limit: 20)
        let block = try XCTUnwrap(blocks.first { $0.text.count > 3 })
        XCTAssertTrue(block.rtl)
        let change = TextChange(startUtf16: 0, endUtf16: 0, text: "بَ😀")
        let receipt = try await core.edit(document, block, change, ime: true)
        XCTAssertEqual(receipt.block.text, "بَ😀" + block.text)
        XCTAssertEqual(receipt.caretUtf16, 4)
        XCTAssertGreaterThan(receipt.save.outbox, 0)
        XCTAssertFalse(receipt.save.synced)
        do {
            // In the middle of the emoji.
            _ = try await core.edit(document, receipt.block, TextChange(startUtf16: 3, endUtf16: 3, text: "x"), ime: false)
            XCTFail("half a character was accepted")
        } catch MobileError.Unsupported {}
    }

    func testCaretsStandOnlyBetweenLetters() {
        // A letter with its mark, an emoji of two halves and a Latin letter.
        let text = "بَ😀A"
        let places: [BoundaryCheck] = (0...6).map { checkTextBoundary(text: text, utf16: $0) }
        XCTAssertEqual(places, [
            .valid(utf8: 0), .graphemeSplit, .valid(utf8: 4), .surrogateSplit, .valid(utf8: 8), .valid(utf8: 9), .outOfRange,
        ])
    }

    func testAScanBecomesADocument() async throws {
        let staging = core.staging
        let made = try await core.scanPages(3) { index, name in
            staging.write(paper(width: 1240, height: index == 1 ? 900 : 1754), as: name)
        }
        let bytes = try Data(contentsOf: staging.url(made.id))
        XCTAssertTrue(bytes.starts(with: Data("%PDF-".utf8)))
        XCTAssertEqual(UInt64(bytes.count), made.bytes)
        let document = try await core.open(.staged(id: made.id))
        XCTAssertEqual(document.info.engine, .wathaeq)
        XCTAssertEqual(document.info.surfaces.count, 3)
        XCTAssertGreaterThan(document.info.surfaces[1].width, document.info.surfaces[1].height)
        // The pictures of the pages are gone.
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: staging.folder.path), [made.id])
    }

    func testABadPageEndsTheScanAndLeavesNothing() async throws {
        let staging = core.staging
        do {
            _ = try await core.scanPages(2) { index, name in
                index == 0
                    ? staging.write(paper(width: 600, height: 800), as: name)
                    : (try? Data("no picture".utf8).write(to: staging.url(name))) != nil
            }
            XCTFail("a page without a picture was accepted")
        } catch let page as RefusedPage {
            XCTAssertEqual(page.number, 2)
        }
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: staging.folder.path), [])
    }

    func testAFileIsCopiedWholeOrNotAtAll() async throws {
        let source = folder.appendingPathComponent("عقد.pdf")
        try Data(repeating: 5, count: 200_000).write(to: source)
        let name = try await core.stage(source)
        XCTAssertFalse(name.contains("عقد"))
        XCTAssertEqual(try Data(contentsOf: core.staging.url(name)).count, 200_000)
        await core.discard(name)

        let staging = core.staging
        XCTAssertThrowsError(try staging.take(source, as: "large", limit: 100_000)) { XCTAssertEqual($0 as? MobileError, .BudgetExceeded) }
        try Data().write(to: source)
        XCTAssertThrowsError(try staging.take(source, as: "empty")) { XCTAssertEqual($0 as? MobileError, .Unsupported) }
        XCTAssertThrowsError(try staging.take(folder, as: "folder")) { XCTAssertEqual($0 as? MobileError, .Unsupported) }
        XCTAssertThrowsError(try staging.take(folder.appendingPathComponent("gone"), as: "gone")) {
            XCTAssertEqual($0 as? MobileError, .PermissionLost)
        }
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: staging.folder.path), [])
    }

    func testTheBudgetIsTheOneOfThePhone() async throws {
        let budget = try await core.budget()
        XCTAssertEqual(budget.ceilingMib, 180)
    }

    @MainActor
    func testADocumentIsShownEditedCopiedAndClosed() async throws {
        let model = ViewerModel(
            core: core,
            document: try await core.open(.sample(engine: .nosos, arabic: true)),
            title: "عرض السعر.docx",
            staged: nil
        )
        var frames = 0
        model.onFrame = { frames += 1 }
        let page = try XCTUnwrap(model.info.surfaces.first)
        let view = PageRegion(page: 0, x: 0, y: 0, width: Int(page.width), height: Int(page.height))
        model.show(Wish(zoomMilli: 1000, regions: [view]))
        let drawn = try await settled { @MainActor in Self.covered(model, view, zoom: 1000) }
        XCTAssertTrue(drawn, "\(model.tiles.page(0, zoom: 1000).count) tiles, failure \(String(describing: model.failure))")
        XCTAssertGreaterThan(frames, 0)

        let blocks = try await model.blocks()
        let block = try XCTUnwrap(blocks.first { $0.text.count > 3 })
        var input = TextInput(block.text)
        let typed = try XCTUnwrap(input.typed("مرحبًا " + block.text, composing: false))
        let edited = try await model.edit(block, typed)
        XCTAssertEqual(edited.text, "مرحبًا " + block.text)
        XCTAssertNotNil(model.save)

        let fitter = try Pen.fitter()
        _ = try fitter.append(samples: (0..<40).map { step in
            PenPoint(x: 50 + Double(step) * 3, y: 90, pressure: 0.6, altitude: 1, time: Double(step) / 60).sample { ($0, $1) }
        })
        model.keep(try fitter.finish(), page: 0) { XCTFail("\($0)") }
        XCTAssertEqual(model.strokes.count, 1)
        await model.undoStroke()
        XCTAssertEqual(model.strokes.count, 0)

        let copy = try await model.export()
        XCTAssertEqual(copy.file.lastPathComponent, "عرض السعر.docx")
        XCTAssertTrue(try Data(contentsOf: copy.file).starts(with: [0x50, 0x4B]))
        model.close()
        let given = try await settled { outstandingLeases() == 0 }
        XCTAssertTrue(given)
    }

    @MainActor
    private static func covered(_ model: ViewerModel, _ view: PageRegion, zoom: UInt32) -> Bool {
        let places = model.tiles.page(UInt32(view.page), zoom: zoom).map(\.place)
        // The corners of the view, and its middle.
        return [(0, 0), (view.width - 1, 0), (0, view.height - 1), (view.width - 1, view.height - 1), (view.width / 2, view.height / 2)]
            .allSatisfy { x, y in
                places.contains { place in
                    Int(place.x) <= x && x < Int(place.x + place.width) && Int(place.y) <= y && y < Int(place.y + place.height)
                }
            }
    }

    @MainActor
    func testAnApprovalIsForThisFileAndThisKey() async throws {
        let model = ViewerModel(
            core: core,
            document: try await core.open(.sample(engine: .wathaeq, arabic: false)),
            title: "",
            staged: nil
        )
        defer { model.close() }
        let key = P256.Signing.PrivateKey()
        try await model.tryApproval(region: "me-ksa") { message in
            Approval(signatureDer: try key.signature(for: message).derRepresentation, publicKey: key.publicKey.x963Representation)
        }
        let other = P256.Signing.PrivateKey()
        do {
            try await model.tryApproval(region: "me-ksa") { message in
                Approval(signatureDer: try other.signature(for: message).derRepresentation, publicKey: key.publicKey.x963Representation)
            }
            XCTFail("the signature of another key was accepted")
        } catch is MobileError {}
    }
}
