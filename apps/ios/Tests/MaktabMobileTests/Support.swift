import CoreGraphics
import Foundation
import MaktabMobile
import XCTest
@testable import MaktabKit

/// A folder of its own for each test, and a core in it.
class CoreTestCase: XCTestCase {
    private(set) var folder: URL!
    private(set) var core: CoreActor!

    override func setUp() async throws {
        folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        core = Self.make(folder)
    }

    override func tearDown() async throws {
        await core.shutdown()
        core = nil
        try FileManager.default.removeItem(at: folder)
        let left = try await settled { outstandingLeases() == 0 }
        XCTAssertTrue(left, "\(outstandingLeases()) leases were not given back")
    }

    private static func make(_ folder: URL) -> CoreActor {
        CoreActor(CoreConfiguration(
            staging: folder.appendingPathComponent("staging"),
            state: folder.appendingPathComponent("state"),
            lowMemory: false,
            region: "me-ksa",
            deviceKey: { Data(repeating: 7, count: 32) }
        ))
    }

    /// The first tile of a sample.
    func tile(_ engine: EngineKind, arabic: Bool = false) async throws -> (OpenDocument, TileKey, PixelLease) {
        let document = try await core.open(.sample(engine: engine, arabic: arabic))
        let plan = try await core.plan(document.id, Viewport(
            surface: 0, zoomMilli: 1000, x: 0, y: 0, width: 256, height: 256, generation: 1, prefetch: false, held: []
        ))
        for _ in 0..<120 {
            for event in try await core.events(document.id, wait: 500) {
                if case let .tile(key, lease) = event {
                    XCTAssertTrue(plan.tiles.contains { $0.tile == key })
                    return (document, key, lease)
                }
            }
        }
        throw MobileError.Internal
    }
}

/// Wait until something is true, or give up.
func settled(_ seconds: Double = 30, _ done: @Sendable () async -> Bool) async throws -> Bool {
    let end = ContinuousClock.now + .seconds(seconds)
    while ContinuousClock.now < end {
        if await done() { return true }
        try await Task.sleep(for: .milliseconds(20))
    }
    return await done()
}

/// A picture of one colour.
func paper(width: Int, height: Int) -> CGImage {
    let context = CGContext(
        data: nil,
        width: width,
        height: height,
        bitsPerComponent: 8,
        bytesPerRow: 0,
        space: CGColorSpace(name: CGColorSpace.sRGB)!,
        bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
    )!
    context.setFillColor(red: 0.96, green: 0.94, blue: 0.9, alpha: 1)
    context.fill(CGRect(x: 0, y: 0, width: width, height: height))
    context.setFillColor(red: 0.1, green: 0.1, blue: 0.2, alpha: 1)
    context.fill(CGRect(x: width / 8, y: height / 2, width: width / 2, height: 12))
    return context.makeImage()!
}
