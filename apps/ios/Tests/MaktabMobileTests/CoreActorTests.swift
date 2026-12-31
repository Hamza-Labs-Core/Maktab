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

    func testCheckpointStreamingStopsAtTheAdvertisedSizeAndRetriesOverflow() async throws {
        func stream(_ bytes: [UInt8]) -> AsyncStream<UInt8> {
            AsyncStream { continuation in
                for byte in bytes { continuation.yield(byte) }
                continuation.finish()
            }
        }
        let exact = try await SignIn.readBody(stream([1, 2]), expected: 2, limit: 2, checkpoint: true)
        XCTAssertEqual(exact, Data([1, 2]))
        for expected in [Int64(3), -1] {
            do {
                // With a known oversize response the stream need never yield a byte.
                let bytes = stream(expected == -1 ? [1, 2, 3] : [])
                _ = try await SignIn.readBody(bytes, expected: expected, limit: 2, checkpoint: true)
                XCTFail("accepted a checkpoint larger than the plan")
            } catch MobileError.Stale {}
        }
        do {
            _ = try await SignIn.readBody(stream([1, 2, 3]), expected: -1, limit: 2, checkpoint: false)
            XCTFail("ignored the ordinary response budget")
        } catch MobileError.BudgetExceeded {}
    }

    func testHealthyFramesResetDelayButCannotHideRepeatedStaleCheckpoints() {
        var backoff = SyncBackoff()
        for _ in 0..<6 { backoff.retry() }
        XCTAssertEqual(backoff.pause, 30)
        backoff.healthy()
        XCTAssertEqual(backoff.pause, 1)
        for attempt in 1...5 {
            backoff.healthy()
            backoff.recovery(2, 7)
            XCTAssertEqual(backoff.stalled(), attempt == 5)
        }
        backoff.recovery(2, 8)
        XCTAssertFalse(backoff.stalled())
        backoff.recovery(3, 8)
        XCTAssertFalse(backoff.stalled())
    }

    func testOfflineParagraphSurvivesCompactionAndResetAndIsEchoed() async throws {
        var root = URL(fileURLWithPath: #filePath)
        for _ in 0..<5 { root.deleteLastPathComponent() }
        let lines = try String(contentsOf: root.appendingPathComponent("tests/fixtures/collab/mobile.txt"), encoding: .utf8)
        let fields = Dictionary(uniqueKeysWithValues: lines.split(separator: "\n").map { line in
            let parts = line.split(separator: " ")
            return (String(parts[0]), String(parts[1]))
        })
        func frame(_ name: String) throws -> Data {
            var value = try XCTUnwrap(fields[name]).replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
            while !value.count.isMultiple(of: 4) { value += "=" }
            return try XCTUnwrap(Data(base64Encoded: value))
        }
        let id = try await core.open(.sample(engine: .nosos, arabic: false), documentID: "03112334-0000-4000-8000-d28d968f8044").id
        let blocks = try await core.blocks(id, first: 0, limit: 20)
        let block = try XCTUnwrap(blocks.first { $0.text.count > 3 })
        _ = try await core.edit(id, block, TextChange(startUtf16: 0, endUtf16: 0, text: "offline "), ime: false)
        let host = "me.maktab.hamzalabs.dev"
        for epoch in 1...2 {
            _ = try await core.connect(id, host: host)
            let step = try await core.step(id, frame: frame(epoch == 1 ? "snapshot1" : "reset"))
            let recovery = try XCTUnwrap(step.recovery)
            XCTAssertEqual(recovery.epoch, UInt32(epoch))
            let replies = try recovery.queries.map { _ in
                try JSONSerialization.data(withJSONObject: ["snapshot": try XCTUnwrap(fields["snapshot2"]), "receipts": [0]])
            }
            try await core.applyCheckpoint(id, host: host, ticket: recovery.ticket, replies: replies, bytes: frame("bytes"))
            await core.disconnect(id)
            let saved = try await core.saved(id)
            XCTAssertEqual(saved?.outbox, 1)
            _ = try await core.connect(id, host: host)
            let sent = try await core.step(id, frame: frame("welcome\(epoch)")).send
            XCTAssertEqual(sent.count, 2)
            XCTAssertEqual(sent[0][27], UInt8(epoch))
            if epoch == 2 {
                // Insert lsn and actor into the canonical OFFER map for the committed echo.
                var echo = sent[0]
                let at = try XCTUnwrap(echo.range(of: Data("ebytes".utf8))).lowerBound
                echo.insert(contentsOf: Data("eactorP".utf8) + Data(repeating: 1, count: 16), at: at)
                echo.insert(contentsOf: [0x63, 108, 115, 110, 8], at: 37)
                echo[36] += 2
                var length = UInt32(echo.count - 36).bigEndian
                withUnsafeBytes(of: &length) { echo.replaceSubrange(32..<36, with: $0) }
                _ = try await core.step(id, frame: echo)
                _ = try await core.step(id, frame: sent[1])
                let done = try await core.saved(id)
                XCTAssertEqual(done?.synced, true)
            }
            let shown = try await core.blocks(id, first: 0, limit: 20)
            XCTAssertTrue(shown.contains { $0.text == "offline " + block.text })
            await core.disconnect(id)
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

    func testTheLookOfAParagraphIsChangedAndTakenBack() async throws {
        let document = try await core.open(.sample(engine: .nosos, arabic: true))
        XCTAssertTrue(document.info.studio)
        let id = document.id
        let before = try await core.look(id, block: 2, start: 0, end: 0)
        XCTAssertTrue(before.rtl)
        XCTAssertFalse(before.bold)
        _ = try await core.change(id, .styleText(block: 2, startUtf16: 0, endUtf16: 0, style: .bold, on: true))
        let receipt = try await core.change(id, .alignText(block: 2, align: .center))
        XCTAssertTrue(receipt.changed && receipt.history.canUndo)
        let after = try await core.look(id, block: 2, start: 0, end: 0)
        XCTAssertTrue(after.bold)
        XCTAssertEqual(after.align, .center)
        _ = try await core.undoEdit(id)
        _ = try await core.undoEdit(id)
        let undone = try await core.look(id, block: 2, start: 0, end: 0)
        XCTAssertEqual(undone, before)
        _ = try await core.redoEdit(id)
        _ = try await core.redoEdit(id)
        let history = try await core.history(id)
        XCTAssertFalse(history.canRedo)
        let redone = try await core.look(id, block: 2, start: 0, end: 0)
        XCTAssertEqual(redone, after)
    }

    func testSlidesCellsAndLayersAreChanged() async throws {
        let slides = try await core.open(.sample(engine: .shara2e7, arabic: true))
        _ = try await core.change(slides.id, .duplicateSlide(slide: 0))
        let copied = try await core.info(slides.id)
        XCTAssertEqual(copied.surfaces.count, slides.info.surfaces.count + 1)
        let objects = try await core.objects(slides.id, slide: 0)
        XCTAssertFalse(objects.isEmpty)

        let sheet = try await core.open(.sample(engine: .jadawel, arabic: true)).id
        for (row, text) in [(UInt32(200), "2"), (201, "4")] {
            let block = try await core.block(sheet, .cell(sheet: 0, row: row, col: 1))
            _ = try await core.edit(sheet, block, TextChange(startUtf16: 0, endUtf16: 0, text: text), ime: false)
        }
        let area = CellArea(sheet: 0, firstRow: 200, firstCol: 1, lastRow: 203, lastCol: 1)
        _ = try await core.change(sheet, .fillCells(area: area, way: .seriesDown(seeds: 2)))
        let last = try await core.block(sheet, .cell(sheet: 0, row: 203, col: 1))
        XCTAssertEqual(last.text, "8")

        let diagram = try await core.open(.sample(engine: .rosoom, arabic: true)).id
        let before = try await core.layers(diagram, page: 0)
        _ = try await core.change(diagram, .addLayer(page: 0, name: "مراجعة"))
        let layers = try await core.layers(diagram, page: 0)
        XCTAssertEqual(layers.count, before.count + 1)
        XCTAssertEqual(layers.last?.name, "مراجعة")
    }

    func testADocumentTakesOnlyItsOwnChanges() async throws {
        let agreement = try await core.open(.sample(engine: .wathaeq, arabic: true))
        XCTAssertFalse(agreement.info.studio)
        do {
            _ = try await core.change(agreement.id, .clearForm)
            XCTFail("a file without a form was cleared")
        } catch let error as MobileError {
            XCTAssertEqual(error, .Unsupported)
            // The words are about the change, and not about a damaged file.
            for language in Language.allCases {
                let words = Words(language)
                XCTAssertEqual(words.refusal(error), words(.changeRefused))
                XCTAssertNotEqual(words.refusal(error), words(FailureCode(error)))
            }
        }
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
