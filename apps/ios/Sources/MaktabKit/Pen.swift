import Foundation
import MaktabMobile

/// One place that the digitizer reported.
public struct PenPoint: Equatable, Sendable {
    public let x: Double
    public let y: Double
    /// From 0 to 1, or nil for a finger, whose pressure means nothing.
    public let pressure: Double?
    /// The angle between the pen and the paper: a right angle when it stands upright.
    public let altitude: Double
    /// Seconds, as the system counts them.
    public let time: TimeInterval

    public init(x: Double, y: Double, pressure: Double?, altitude: Double, time: TimeInterval) {
        self.x = x
        self.y = y
        self.pressure = pressure
        self.altitude = altitude
        self.time = time
    }

    /// The sample for the core, with `place` turning the view into points of the page.
    public func sample(_ place: (Double, Double) -> (Double, Double)) -> InkSample {
        let (x, y) = place(x, y)
        return InkSample(
            x: Float(x),
            y: Float(y),
            pressure: Float(min(1, max(0, pressure ?? 0.5))),
            tilt: Float(max(0, .pi / 2 - altitude)),
            timestampMs: UInt64(max(0, time * 1000))
        )
    }
}

/// How the pen of the app writes.
public enum Pen {
    public static let tolerance: Float = 0.35
    public static let width: Float = 1.8
    public static let colour: UInt32 = 0x2B2A6B

    public static func fitter() throws -> InkFitter {
        try InkFitter(tolerance: tolerance, width: width, color: colour)
    }

    /// Red, green and blue from 0 to 1.
    public static func parts(_ colour: UInt32) -> [Double] {
        [16, 8, 0].map { Double(colour >> $0 & 0xFF) / 255 }
    }
}

/// A short straight piece of a curve, with the width that the pen had there.
public struct PenPiece: Equatable, Sendable {
    public let fromX: Double
    public let fromY: Double
    public let toX: Double
    public let toY: Double
    public let width: Double
}

extension InkCurve {
    static let steps = 8

    /// The curve as pieces, because the system cannot draw a line that gets thicker.
    public var pieces: [PenPiece] {
        var from = (Double(x0), Double(y0))
        return (1...Self.steps).map { step in
            let t = Double(step) / Double(Self.steps)
            let s = 1 - t
            let (a, b, c, d) = (s * s * s, 3 * s * s * t, 3 * s * t * t, t * t * t)
            let to = (
                a * Double(x0) + b * Double(x1) + c * Double(x2) + d * Double(x3),
                a * Double(y0) + b * Double(y1) + c * Double(y2) + d * Double(y3)
            )
            defer { from = to }
            return PenPiece(
                fromX: from.0,
                fromY: from.1,
                toX: to.0,
                toY: to.1,
                width: Double(widthStart) * s + Double(widthEnd) * t
            )
        }
    }
}
