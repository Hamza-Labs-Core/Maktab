import Foundation

final class SpikeProgressObserver: ProgressObserver, @unchecked Sendable {
    func onProgress(completed: UInt32, total: UInt32) {
        _ = (completed, total)
    }
}

public actor MaktabSwift6SpikeDriver {
    private let handle: MobileDocumentHandle

    public init(regionTag: String, pages: UInt32) throws {
        self.handle = try MobileDocumentHandle.open(regionTag: regionTag, pages: pages)
    }

    public func leaseFirstTile() throws -> TileLease {
        let observer = SpikeProgressObserver()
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
