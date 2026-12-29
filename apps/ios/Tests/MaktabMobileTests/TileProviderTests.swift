import CoreGraphics
import Foundation
import MaktabMobile
import XCTest
@testable import MaktabKit

final class TileProviderTests: CoreTestCase {
    func testAPictureKeepsItsPixelsUntilItIsGone() async throws {
        let (document, _, lease) = try await tile(.wathaeq)
        var held: PixelLease? = lease
        XCTAssertGreaterThanOrEqual(outstandingLeases(), 1)
        weak var watched = held
        var picture: CGImage? = TileProvider.image(lease)
        XCTAssertNotNil(picture)
        // The picture shows the memory of Rust and no copy of it.
        XCTAssertEqual(picture?.bytesPerRow, lease.stride)
        XCTAssertEqual(picture?.alphaInfo, .premultipliedLast)
        XCTAssertEqual(picture?.byteOrderInfo, .order32Big)
        XCTAssertEqual(picture?.colorSpace?.name, CGColorSpace.sRGB)
        held = nil
        await core.close(document.id)
        // The document is closed, and the picture can still be drawn.
        let first = try XCTUnwrap(picture.map { Self.pixels($0) })
        XCTAssertGreaterThan(Set(first).count, 1)
        XCTAssertNotNil(watched)
        picture = nil
    }

    func testATicketOfNobodyIsRefused() {
        XCTAssertThrowsError(try PixelLease(session: 99_999, ticket: 1)) { error in
            XCTAssertNotEqual((error as? LeaseError)?.status, 0)
        }
    }

    func testDarkPagesTurnLightAndKeepTheHue() async throws {
        let ground = TileProvider.darkColour([1, 1, 1])
        XCTAssertEqual(ground[0], 0x1C / 255, accuracy: 0.005)
        XCTAssertEqual(ground[1], 0x1A / 255, accuracy: 0.005)
        XCTAssertEqual(ground[2], 0x1B / 255, accuracy: 0.005)
        XCTAssertEqual(TileProvider.darkColour([0, 0, 0]), [1, 1, 1])
        // Dark blue ink becomes light blue.
        let ink = TileProvider.darkColour([0, 0, 0.5])
        XCTAssertGreaterThan(ink[2], ink[0])

        let (_, _, lease) = try await tile(.shara2e7)
        let made = try XCTUnwrap(TileProvider.darkPixels(lease))
        for y in stride(from: 0, to: lease.height, by: 37) {
            for x in stride(from: 0, to: lease.width, by: 23) {
                let from = (0..<4).map { lease.pointer.load(fromByteOffset: y * lease.stride + x * 4 + $0, as: UInt8.self) }
                let to = (0..<4).map { made[y * lease.width * 4 + x * 4 + $0] }
                XCTAssertEqual(from[3], 255)
                XCTAssertEqual(to[3], 255)
                let wanted = TileProvider.darkColour(from.prefix(3).map { Double($0) / 255 })
                for part in 0..<3 { XCTAssertEqual(Double(to[part]), wanted[part] * 255, accuracy: 1.5) }
            }
        }
    }

    private static func pixels(_ picture: CGImage) -> [UInt32] {
        var out = [UInt32](repeating: 0, count: picture.width * picture.height)
        out.withUnsafeMutableBytes { target in
            let context = CGContext(
                data: target.baseAddress,
                width: picture.width,
                height: picture.height,
                bitsPerComponent: 8,
                bytesPerRow: picture.width * 4,
                space: CGColorSpace(name: CGColorSpace.sRGB)!,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            )
            context?.draw(picture, in: CGRect(x: 0, y: 0, width: picture.width, height: picture.height))
        }
        return out
    }
}
