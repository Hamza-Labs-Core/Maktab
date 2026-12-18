import Foundation
@preconcurrency import MaktabMobileSpikeFFI

final class PreconcurrencyProgressObserver: ProgressObserver, @unchecked Sendable {
    func onProgress(completed: UInt32, total: UInt32) {
        _ = (completed, total)
    }
}

/// Swift 6 strict-concurrency actor facade over a Swift 5 UniFFI bridge module.
public actor MaktabSwift6ActorFacade {
    private let handle: MobileDocumentHandle

    public init(regionTag: String, pages: UInt32) throws {
        self.handle = try MobileDocumentHandle.open(regionTag: regionTag, pages: pages)
    }

    public func leaseFirstTile() throws -> TileLease {
        let observer = PreconcurrencyProgressObserver()
        return try handle.leaseTile(
            page: 0,
            rect: TileRect(x: 0, y: 0, width: 512, height: 512),
            observer: observer
        )
    }

    public func renderFirstTileAsync() async throws -> Data {
        try await handle.renderTileAsync(
            page: 0,
            rect: TileRect(x: 0, y: 0, width: 64, height: 64)
        )
    }

    public func close() {
        handle.close()
    }
}
