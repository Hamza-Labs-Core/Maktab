import CoreGraphics
import Foundation
import MaktabMobile

/// Which page could not be used, from 1.
public struct RefusedPage: Error, Equatable, Sendable {
    public let number: Int
}

extension CoreActor {
    /// Write a PDF with one page after the other, so only one picture is in the memory.
    /// `write` puts page `index` as a JPEG under the staged name it gets. Nothing stays of a
    /// scan that did not end well.
    public func scanPages(_ count: Int, write: @Sendable (Int, String) async -> Bool) async throws -> StagedFile {
        try beginScan()
        do {
            for index in 0..<count {
                let name = try newStagedName()
                let written = await write(index, name)
                defer { discard(name) }
                guard written else { throw RefusedPage(number: index + 1) }
                do {
                    _ = try appendPage(name)
                } catch MobileError.Unsupported {
                    throw RefusedPage(number: index + 1)
                }
            }
            return try finishScan()
        } catch {
            cancelScan()
            throw error
        }
    }
}
