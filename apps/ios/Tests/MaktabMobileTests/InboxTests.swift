import CryptoKit
import Foundation
import XCTest
@testable import InboxKit

/// What the Share Extension leaves and what the app finds.
final class InboxTests: XCTestCase {
    private var folder: URL!
    private var inbox: Inbox!
    private let key = SymmetricKey(data: Data(repeating: 9, count: 32))
    private var files: FileManager { .default }

    override func setUpWithError() throws {
        folder = files.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        inbox = try Inbox(folder: folder.appendingPathComponent("inbox"), key: key)
    }

    override func tearDownWithError() throws { try files.removeItem(at: folder) }

    private func source(_ bytes: Data) throws -> URL {
        let file = folder.appendingPathComponent("راتب محمد.pdf")
        try bytes.write(to: file)
        return file
    }

    private func pdf(_ count: Int) -> Data { Data("%PDF-1.7 سري".utf8) + Data((0..<count).map { UInt8(truncatingIfNeeded: $0 &* 31) }) }
    private func stored(_ item: ShareManifest, _ end: String) -> URL { inbox.folder.appendingPathComponent("\(item.id).\(end)") }
    private func names() throws -> [String] { try files.contentsOfDirectory(atPath: inbox.folder.path).filter { $0 != "log" } }

    func testAFileArrivesWholeAndSealed() throws {
        let plain = pdf(200_000)
        let item = try inbox.take(from: source(plain))
        XCTAssertEqual(item.kind, .pdf)
        XCTAssertEqual(item.chunks, 4)
        // Nobody sees it before it is announced.
        XCTAssertEqual(inbox.waiting(), [])
        try inbox.publish([item])
        XCTAssertEqual(inbox.waiting(), [item])

        // Four records of up to 64 KiB, each with a tag of 16 bytes, and nothing that can be read.
        let sealed = try Data(contentsOf: stored(item, "sealed"))
        XCTAssertEqual(sealed.count, plain.count + 4 * 16)
        for part in ["%PDF", "سري", "راتب"] {
            XCTAssertNil(sealed.range(of: Data(part.utf8)))
            XCTAssertNil(try Data(contentsOf: stored(item, "ready")).range(of: Data(part.utf8)))
        }
        XCTAssertEqual(Set(try names()), ["\(item.id).sealed", "\(item.id).ready"])

        let target = folder.appendingPathComponent("copy")
        try inbox.open(item, to: target)
        XCTAssertEqual(try Data(contentsOf: target), plain)
        // It stays until the app says that it is open.
        XCTAssertEqual(inbox.waiting(), [item])
        inbox.remove(item)
        XCTAssertEqual(try names(), [])
    }

    func testAChangedShortenedOrMixedUpFileIsRefused() throws {
        let item = try inbox.take(from: source(pdf(200_000)))
        try inbox.publish([item])
        let good = try Data(contentsOf: stored(item, "sealed"))
        let record = 64 * 1024 + 16
        var flipped = good
        flipped[70_000] ^= 1
        let swapped = good[record..<2 * record] + good[..<record] + good[(2 * record)...]
        let target = folder.appendingPathComponent("copy")
        for bad in [flipped, good.dropLast(1), good.prefix(3 * record), Data(swapped), Data()] {
            try Data(bad).write(to: stored(item, "sealed"))
            XCTAssertThrowsError(try inbox.open(item, to: target)) { XCTAssertEqual($0 as? InboxError, .damaged) }
            XCTAssertFalse(files.fileExists(atPath: target.path))
            XCTAssertFalse(files.fileExists(atPath: target.appendingPathExtension("part").path))
        }
        // A key of another device.
        let other = try Inbox(folder: inbox.folder, key: SymmetricKey(size: .bits256))
        XCTAssertEqual(other.waiting(), [])
    }

    func testTheSameFileSharedTwiceIsThereOnce() throws {
        let first = try inbox.take(from: source(pdf(10)))
        let again = try inbox.take(from: source(pdf(10)))
        let other = try inbox.take(from: source(pdf(11)))
        try inbox.publish([first, again, other])
        XCTAssertEqual(Set(inbox.waiting().map(\.sha256)), [first.sha256, other.sha256])
        XCTAssertEqual(try names().count, 4)
    }

    func testWhatWasNeverAnnouncedIsSweptOnceItIsOld() throws {
        let announced = try inbox.take(from: source(pdf(10)))
        try inbox.publish([announced])
        // The extension was ended between the two steps.
        _ = try inbox.take(from: source(pdf(11)))
        try Data([1]).write(to: inbox.folder.appendingPathComponent("\(ShareManifest.newID()).part"))
        inbox.sweep()
        XCTAssertEqual(try names().count, 4)
        inbox.sweep(olderThan: 0)
        XCTAssertEqual(Set(try names()), ["\(announced.id).sealed", "\(announced.id).ready"])
        XCTAssertEqual(inbox.waiting(), [announced])
    }

    func testStoppingAndEmptyFilesLeaveNothing() throws {
        var asked = 0
        XCTAssertThrowsError(try inbox.take(from: source(pdf(300_000))) {
            asked += 1
            return asked > 2
        }) { XCTAssertEqual($0 as? InboxError, .cancelled) }
        XCTAssertThrowsError(try inbox.take(from: source(Data()))) { XCTAssertEqual($0 as? InboxError, .unavailable) }
        XCTAssertEqual(try names(), [])
    }

    /// The system gives an extension little memory, whatever the size of the file is.
    func testALargeFileNeedsLittleMemory() throws {
        let large = try source(pdf(10))
        let handle = try FileHandle(forWritingTo: large)
        try handle.truncate(atOffset: 100 * 1024 * 1024)
        try handle.close()
        let before = Self.footprint()
        var most = before
        let item = try inbox.take(from: large) {
            most = max(most, Self.footprint())
            return false
        }
        XCTAssertEqual(item.chunks, 1600)
        XCTAssertGreaterThan(before, 0)
        XCTAssertLessThan(most - before, 8 * 1024 * 1024)
    }

    /// The bytes that the system counts for this process.
    private static func footprint() -> Int64 {
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
        let status = withUnsafeMutablePointer(to: &info) { info in
            info.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                task_info(task_self_trap(), task_flavor_t(TASK_VM_INFO), $0, &count)
            }
        }
        return status == KERN_SUCCESS ? Int64(info.phys_footprint) : 0
    }

    func testAManifestIsTheRecordOfTheCore() throws {
        let item = ShareManifest(id: ShareManifest.newID(), kind: .office, plainBytes: 65_537, sha256: String(repeating: "a", count: 64), createdUnix: 5)
        let made = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(item)) as? [String: Any])
        XCTAssertEqual(Set(made.keys), ["version", "item_id", "kind", "chunks", "plain_bytes", "sha256", "created_unix"])
        XCTAssertEqual(made["chunks"] as? Int, 2)
        XCTAssertEqual(made["kind"] as? String, "office")
        XCTAssertNoThrow(try item.validate())
        for id in ["../../x", "", ShareManifest.newID().uppercased()] {
            let bad = ShareManifest(id: id, kind: .pdf, plainBytes: 1, sha256: item.sha256, createdUnix: 0)
            XCTAssertThrowsError(try bad.validate())
        }
        let large = ShareManifest(id: item.id, kind: .pdf, plainBytes: ShareManifest.maxItemBytes + 1, sha256: item.sha256, createdUnix: 0)
        XCTAssertThrowsError(try large.validate()) { XCTAssertEqual($0 as? InboxError, .tooLarge) }
    }

    func testTheKindIsFoundInTheBytes() {
        XCTAssertEqual(ShareItemKind(firstBytes: Data("%PDF-1.4".utf8)), .pdf)
        XCTAssertEqual(ShareItemKind(firstBytes: Data([0x50, 0x4B, 3, 4, 0])), .office)
        XCTAssertEqual(ShareItemKind(firstBytes: Data("<?xml version=\"1.0\"?><mxfile host=\"x\">".utf8)), .diagram)
        XCTAssertEqual(ShareItemKind(firstBytes: Data([0xFF, 0xD8, 0xFF, 0xE0])), .image)
        XCTAssertEqual(ShareItemKind(firstBytes: Data([0, 0, 0, 24]) + Data("ftypheic".utf8)), .image)
        XCTAssertEqual(ShareItemKind(firstBytes: Data("hello".utf8)), .other)
    }

    func testTheLogStaysSmallAndSaysNothingAboutFiles() throws {
        _ = try inbox.take(from: source(pdf(10)))
        XCTAssertEqual(inbox.diagnostics, ["{\"event\":\"inbox.copy\",\"outcome\":\"done\",\"count\":1}"])
        let log = InboxLog(file: inbox.folder.appendingPathComponent("log"), key: key)
        for count in 0..<2000 { log.write(.claim, outcome: "done", count: UInt64(count)) }
        let bytes = try Data(contentsOf: log.file)
        XCTAssertLessThanOrEqual(bytes.count, 64 * 1024)
        XCTAssertNil(bytes.range(of: Data("inbox".utf8)))
        XCTAssertEqual(log.read().last, "{\"event\":\"inbox.claim\",\"outcome\":\"done\",\"count\":1999}")
        XCTAssertFalse(inbox.diagnostics.joined().contains("راتب"))
    }
}
