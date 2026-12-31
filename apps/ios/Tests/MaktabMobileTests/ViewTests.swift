import Foundation
import MaktabMobile
import XCTest
@testable import MaktabKit

/// The parts of the view that only count.
final class ViewTests: XCTestCase {
    private let pages = PageLayout(
        Array(repeating: PageSize(width: 600, height: 800), count: 5) + [PageSize(width: 300, height: 400)],
        gap: 10
    )

    func testPagesStandBelowEachOtherAndInTheMiddle() {
        XCTAssertEqual(pages.width, 600)
        XCTAssertEqual(pages.height, 5 * 810 + 400)
        XCTAssertEqual(pages.left(5), 150)
        XCTAssertEqual(pages.page(at: -50), 0)
        XCTAssertEqual(pages.page(at: 805), 0)
        XCTAssertEqual(pages.page(at: 810), 1)
        XCTAssertEqual(pages.page(at: 1e9), 5)
        XCTAssertEqual(pages.margin(view: 1000, length: 600), 200)
        XCTAssertEqual(pages.margin(view: 500, length: 600), 0)
    }

    func testOnlyVisiblePartsAreAskedForAndTheMiddlePageIsFirst() {
        let seen = Camera(scale: 1, x: 0, y: 700).visible(pages, viewWidth: 600, viewHeight: 1000)
        XCTAssertEqual(seen.map(\.page), [1, 0, 2])
        XCTAssertEqual(seen[0].y, 0)
        XCTAssertTrue((800...801).contains(seen[0].height))
        XCTAssertEqual(seen[1].y, 700)
        XCTAssertTrue((100...101).contains(seen[1].height))
        XCTAssertEqual(seen[2].height, 1000 - (2 * 810 - 700))
        XCTAssertEqual(Camera(scale: 1, x: 0, y: 0).visible(PageLayout([], gap: 1), viewWidth: 10, viewHeight: 10), [])
        // Pulled over the top.
        XCTAssertEqual(Camera(scale: 1, x: 0, y: -90).visible(pages, viewWidth: 600, viewHeight: 80), [])
    }

    func testTheFirstAndTheLastPageAreNamedAtTheEnds() {
        XCTAssertEqual(Camera(scale: 1, x: 0, y: 0).page(pages, viewHeight: 1000), 0)
        XCTAssertEqual(Camera(scale: 1, x: 0, y: 1725).page(pages, viewHeight: 1000), 2)
        XCTAssertEqual(Camera(scale: 1, x: 0, y: 3450).page(pages, viewHeight: 1000), 5)
        // Everything is in view.
        XCTAssertEqual(Camera(scale: 0.1, x: 0, y: -200).page(pages, viewHeight: 1000), 0)
    }

    private func tile(_ col: UInt32, zoom: UInt32 = 1000, surface: UInt32 = 0) -> PlannedTile {
        PlannedTile(tile: TileKey(surface: surface, zoomMilli: zoom, col: col, row: 0), x: 0, y: 0, width: 1, height: 1)
    }

    private func pictures(_ store: TileStore<String>, zoom: UInt32 = 1000) -> [String] {
        store.page(0, zoom: zoom).map(\.picture)
    }

    func testOldTilesMakeRoomAndVisibleOnesStay() {
        let store = TileStore<String>(limit: 100)
        store.put(tile(0), "a", bytes: 40, needed: [])
        store.put(tile(1), "b", bytes: 40, needed: [])
        store.put(tile(2), "c", bytes: 40, needed: [tile(0).tile])
        XCTAssertEqual(pictures(store), ["a", "c"])
        // Three visible tiles are more than the limit, and still none of them goes.
        store.put(tile(3), "d", bytes: 40, needed: [tile(0).tile, tile(2).tile])
        XCTAssertEqual(pictures(store), ["a", "c", "d"])
        XCTAssertEqual(store.bytes, 120)
        store.put(tile(3), "e", bytes: 30, needed: [tile(0).tile, tile(2).tile])
        XCTAssertEqual(pictures(store), ["a", "c", "e"])
        XCTAssertEqual(store.bytes, 110)
    }

    func testPicturesOfAnotherZoomLieBelowUntilThePageIsComplete() {
        let store = TileStore<String>(limit: 100)
        store.put(tile(0, zoom: 2000), "new", bytes: 10, needed: [])
        store.put(tile(0), "old", bytes: 10, needed: [])
        store.put(tile(0, surface: 1), "other page", bytes: 10, needed: [])
        XCTAssertEqual(pictures(store, zoom: 2000), ["old", "new"])
        XCTAssertEqual(store.held(0, zoom: 2000), [tile(0, zoom: 2000).tile])
        store.settle(0, zoom: 2000)
        XCTAssertEqual(pictures(store, zoom: 2000), ["new"])
        XCTAssertEqual(store.page(1, zoom: 1000).count, 1)
        store.clear()
        XCTAssertEqual(store.bytes, 0)
    }

    func testAWordIsSavedWhenTheKeyboardHasFinishedIt() throws {
        var input = TextInput("مرحبا")
        XCTAssertNil(input.typed("مرحبا بك", composing: true))
        let edit = try XCTUnwrap(input.typed("مرحبا بك", composing: false))
        XCTAssertTrue(edit.ime)
        XCTAssertEqual(edit.change, TextChange(startUtf16: 5, endUtf16: 5, text: " بك"))
        input.accepted("مرحبا بك")
        XCTAssertNil(input.pending)
        _ = input.typed("مرحبا بكم", composing: false)
        input.refused()
        XCTAssertEqual(input.text, "مرحبا بك")
    }

    func testCellsHaveTheNamesOfASpreadsheet() {
        func name(_ row: UInt32, _ col: UInt32) -> String? { EditTarget.cell(sheet: 0, row: row, col: col).cellName }
        XCTAssertEqual(name(0, 0), "A1")
        XCTAssertEqual(name(8, 25), "Z9")
        XCTAssertEqual(name(9, 26), "AA10")
        XCTAssertEqual(name(1_048_575, 16_383), "XFD1048576")
        XCTAssertNil(EditTarget.paragraph(block: 3).cellName)
    }

    func testAPenPointBecomesASampleOfThePage() {
        let pen = PenPoint(x: 10, y: 20, pressure: 1.4, altitude: .pi / 2 - 0.4, time: 2.5).sample { ($0 / 2, $1 / 2) }
        XCTAssertEqual(pen.x, 5)
        XCTAssertEqual(pen.y, 10)
        XCTAssertEqual(pen.pressure, 1)
        XCTAssertEqual(pen.tilt, 0.4, accuracy: 0.001)
        XCTAssertEqual(pen.timestampMs, 2500)
        let finger = PenPoint(x: 0, y: 0, pressure: nil, altitude: 2, time: 0).sample { ($0, $1) }
        XCTAssertEqual(finger.pressure, 0.5)
        XCTAssertEqual(finger.tilt, 0)
    }

    func testPiecesOfACurveMeet() throws {
        let fitter = try Pen.fitter()
        _ = try fitter.append(samples: (0..<30).map { step in
            let t = Double(step) / 5
            return PenPoint(x: t * 40, y: sin(t) * 30, pressure: 0.3 + t / 12, altitude: 1, time: t).sample { ($0, $1) }
        })
        let pieces = try fitter.finish().curves.flatMap(\.pieces)
        XCTAssertGreaterThan(pieces.count, InkCurve.steps)
        for (one, next) in zip(pieces, pieces.dropFirst()) {
            XCTAssertEqual(one.toX, next.fromX, accuracy: 0.01)
            XCTAssertEqual(one.toY, next.fromY, accuracy: 0.01)
        }
        XCTAssertTrue(pieces.allSatisfy { $0.width > 0 })
    }

    func testNamesOfCellsAreReadWithTheDigitsOfBothKeyboards() {
        XCTAssertEqual(CellPlace(" b12 "), CellPlace(row: 11, col: 1))
        XCTAssertEqual(CellPlace("AB١٢"), CellPlace(row: 11, col: 27))
        XCTAssertEqual(CellPlace("XFD1048576"), CellPlace(row: 1_048_575, col: 16_383))
        for name in ["", "B", "12", "B0", "B-1", "XFE1", "A1048577", "ABCD1", "É1", "ب1", "A1 B2"] {
            XCTAssertNil(CellPlace(name), name)
        }
        XCTAssertEqual(CellRange("B1:A3"), CellRange("A1:B3"))
        XCTAssertEqual(CellRange("C5")?.from, CellRange("C5")?.to)
        for name in ["", ":", "A1:", "A1:B2:C3"] { XCTAssertNil(CellRange(name), name) }
    }

    func testCellsAreFilledTowardsTheLastOne() throws {
        let cells = try XCTUnwrap(CellRange("A1:B2"))
        func fill(_ last: String, _ series: Bool) throws -> StudioCommand? {
            cells.fill(sheet: 3, to: try XCTUnwrap(CellPlace(last)), series: series)
        }
        func area(_ row: UInt32, _ col: UInt32, _ lastRow: UInt32, _ lastCol: UInt32) -> CellArea {
            CellArea(sheet: 3, firstRow: row, firstCol: col, lastRow: lastRow, lastCol: lastCol)
        }
        XCTAssertEqual(try fill("B10", false), .fillCells(area: area(1, 0, 9, 1), way: .down))
        XCTAssertEqual(try fill("A10", true), .fillCells(area: area(0, 0, 9, 1), way: .seriesDown(seeds: 2)))
        XCTAssertEqual(try fill("F2", false), .fillCells(area: area(0, 1, 1, 5), way: .right))
        XCTAssertEqual(try fill("F1", true), .fillCells(area: area(0, 0, 1, 5), way: .seriesRight(seeds: 2)))
        // Neither below nor beside, and nothing to fill.
        for last in ["F10", "A1", "B2"] { XCTAssertNil(try fill(last, true), last) }
    }
}
