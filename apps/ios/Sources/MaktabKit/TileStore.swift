import MaktabMobile

/// The tiles that the app holds, within a limit. A tile that is on the screen is never dropped.
public final class TileStore<Picture> {
    public struct Entry {
        public let place: PlannedTile
        public let picture: Picture
        let bytes: Int
    }

    private let limit: Int
    // In the order of arrival, the oldest first.
    private var entries: [Entry] = []
    public private(set) var bytes = 0

    public init(limit: Int) { self.limit = limit }

    /// Keep a tile. Older ones that are not in `needed` make room for it.
    public func put(_ place: PlannedTile, _ picture: Picture, bytes size: Int, needed: Set<TileKey>) {
        remove { $0 == place.tile }
        entries.append(Entry(place: place, picture: picture, bytes: size))
        bytes += size
        for entry in entries where entry.place.tile != place.tile && !needed.contains(entry.place.tile) {
            if bytes <= limit { break }
            remove { $0 == entry.place.tile }
        }
    }

    /// The tiles of a page. Those of other zoom levels come first, to be drawn below.
    public func page(_ surface: UInt32, zoom: UInt32) -> [Entry] {
        let own = entries.filter { $0.place.tile.surface == surface }
        return own.filter { $0.place.tile.zoomMilli != zoom } + own.filter { $0.place.tile.zoomMilli == zoom }
    }

    public func held(_ surface: UInt32, zoom: UInt32) -> [TileKey] {
        entries.map(\.place.tile).filter { $0.surface == surface && $0.zoomMilli == zoom }
    }

    /// Forget pictures of another zoom once a page is complete at this one.
    public func settle(_ surface: UInt32, zoom: UInt32) {
        remove { $0.surface == surface && $0.zoomMilli != zoom }
    }

    public func clear() { remove { _ in true } }

    private func remove(_ goes: (TileKey) -> Bool) {
        entries.removeAll { entry in
            guard goes(entry.place.tile) else { return false }
            bytes -= entry.bytes
            return true
        }
    }
}
