import Accelerate
import CoreGraphics
import Foundation
import MaktabMobileFFI

/// Pixels of Rust that stay where they are, readable until the last owner lets go. Then
/// `mk_release_v1` ends the lease, on whichever thread that is.
public final class PixelLease: Sendable {
    public let id: UInt64
    public let width: Int
    public let height: Int
    public let stride: Int
    public let byteCount: Int
    /// A pointer that is only read. As a number it can go from the core to the main thread.
    private let address: UInt

    /// Exchange a ticket for its pixels. A ticket works once, also when it is refused.
    init(session: UInt64, ticket: UInt64) throws(LeaseError) {
        var pixels = MkPixelsV1()
        pixels.version = UInt32(MK_PIXELS_VERSION)
        pixels.struct_size = UInt32(MemoryLayout<MkPixelsV1>.size)
        let status = mk_acquire_v1(session, ticket, &pixels)
        guard status == MK_OK else { throw LeaseError(status: status) }
        id = pixels.lease_id
        width = Int(pixels.width)
        height = Int(pixels.height)
        stride = Int(pixels.stride_bytes)
        byteCount = Int(pixels.byte_len)
        address = UInt(bitPattern: pixels.data)
        // From here on `deinit` gives the lease back.
        let sound = pixels.format == UInt32(MK_FORMAT_RGBA8_PREMUL_SRGB) && address != 0
            && width > 0 && height > 0 && stride >= width * 4 && byteCount >= stride * height
        guard sound else { throw LeaseError(status: MK_INTERNAL) }
    }

    deinit { mk_release_v1(id) }

    public var pointer: UnsafeRawPointer { UnsafeRawPointer(bitPattern: address)! }
}

public struct LeaseError: Error, Equatable, Sendable {
    public let status: Int32
}

/// Makes pictures of leased tiles.
public enum TileProvider {
    /// A picture of the pixels where they are. The picture owns the lease from now on, also
    /// while Core Animation still shows it.
    public static func image(_ lease: PixelLease) -> CGImage? {
        let held = Unmanaged.passRetained(lease)
        let release: CGDataProviderReleaseDataCallback = { info, _, _ in
            if let info { Unmanaged<PixelLease>.fromOpaque(info).release() }
        }
        guard let provider = CGDataProvider(
            dataInfo: held.toOpaque(),
            data: lease.pointer,
            size: lease.byteCount,
            releaseData: release
        ) else {
            held.release()
            return nil
        }
        // If this fails, the provider goes and takes the lease with it.
        return picture(provider, width: lease.width, height: lease.height, stride: lease.stride)
    }

    /// The same picture with a dark page. It is a copy, and the lease is not kept.
    public static func darkImage(_ lease: PixelLease) -> CGImage? {
        guard let pixels = darkPixels(lease), let provider = CGDataProvider(data: pixels as CFData) else { return nil }
        return picture(provider, width: lease.width, height: lease.height, stride: lease.width * 4)
    }

    /// 255 minus the colour turned halfway round: light becomes dark, and every hue stays. The
    /// white of the paper becomes the dark ground of the app and not pure black.
    /// Rows are red, green and blue of the result.
    static let dark: [[Double]] = [
        [0.511, -1.273, -0.128],
        [-0.383, -0.387, -0.130],
        [-0.381, -1.279, 0.765],
    ]

    /// One colour on a dark page, for what is drawn over the tiles. Parts from 0 to 1.
    public static func darkColour(_ colour: [Double]) -> [Double] {
        dark.map { row in min(1, max(0, 1 + zip(row, colour).reduce(0) { $0 + $1.0 * $1.1 })) }
    }

    static func darkPixels(_ lease: PixelLease) -> Data? {
        let divisor = 1024.0
        // vImage wants the matrix the other way round: a row for each channel of the source.
        var matrix = [Int16](repeating: 0, count: 16)
        for (to, row) in dark.enumerated() {
            for (from, part) in row.enumerated() { matrix[from * 4 + to] = Int16((part * divisor).rounded()) }
        }
        matrix[15] = Int16(divisor)
        let half = Int32(divisor / 2)
        let bias = [Int32](repeating: Int32(255 * divisor) + half, count: 3) + [half]
        let stride = lease.width * 4
        var out = Data(count: stride * lease.height)
        let status = out.withUnsafeMutableBytes { target in
            var from = vImage_Buffer(
                data: UnsafeMutableRawPointer(mutating: lease.pointer),
                height: vImagePixelCount(lease.height),
                width: vImagePixelCount(lease.width),
                rowBytes: lease.stride
            )
            var to = vImage_Buffer(
                data: target.baseAddress,
                height: vImagePixelCount(lease.height),
                width: vImagePixelCount(lease.width),
                rowBytes: stride
            )
            return vImageMatrixMultiply_ARGB8888(&from, &to, matrix, Int32(divisor), nil, bias, vImage_Flags(kvImageNoFlags))
        }
        return status == kvImageNoError ? out : nil
    }

    private static func picture(_ provider: CGDataProvider, width: Int, height: Int, stride: Int) -> CGImage? {
        guard let space = CGColorSpace(name: CGColorSpace.sRGB) else { return nil }
        return CGImage(
            width: width,
            height: height,
            bitsPerComponent: 8,
            bitsPerPixel: 32,
            bytesPerRow: stride,
            space: space,
            bitmapInfo: CGBitmapInfo(
                rawValue: CGBitmapInfo.byteOrder32Big.rawValue | CGImageAlphaInfo.premultipliedLast.rawValue
            ),
            provider: provider,
            decode: nil,
            shouldInterpolate: true,
            intent: .defaultIntent
        )
    }
}
