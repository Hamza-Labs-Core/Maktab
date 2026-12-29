package dev.hamzalabs.maktab.viewer

import dev.hamzalabs.maktab.core.generated.PlannedTile
import dev.hamzalabs.maktab.core.generated.TileKey

/**
 * The tiles that the app holds, within a limit. A tile that is on the screen is never dropped.
 * Used on the main thread only.
 */
class TileStore<T : Any>(private val limitBytes: Long, private val drop: (T) -> Unit) {
    class Entry<T>(val place: PlannedTile, val picture: T, val bytes: Long)

    // In the order of arrival, the oldest first.
    private val entries = LinkedHashMap<TileKey, Entry<T>>()
    var bytes = 0L
        private set

    /** Keep a tile. Older ones that are not in [needed] make room for it. */
    fun put(place: PlannedTile, picture: T, size: Long, needed: Set<TileKey>) {
        remove(place.tile)
        entries[place.tile] = Entry(place, picture, size)
        bytes += size
        val old = entries.keys.filter { it != place.tile && it !in needed }
        for (key in old) {
            if (bytes <= limitBytes) break
            remove(key)
        }
    }

    /** The tiles of a page. Those of other zoom levels come first, to be drawn below. */
    fun page(surface: UInt, zoom: UInt): List<Entry<T>> = entries.values
        .filter { it.place.tile.surface == surface }
        .sortedBy { it.place.tile.zoomMilli == zoom }

    fun held(surface: UInt, zoom: UInt): List<TileKey> =
        entries.keys.filter { it.surface == surface && it.zoomMilli == zoom }

    /** Forget pictures of another zoom once a page is complete at this one. */
    fun settle(surface: UInt, zoom: UInt) {
        entries.keys.filter { it.surface == surface && it.zoomMilli != zoom }.forEach(::remove)
    }

    fun clear() = entries.keys.toList().forEach(::remove)

    private fun remove(key: TileKey) {
        entries.remove(key)?.let {
            bytes -= it.bytes
            drop(it.picture)
        }
    }
}
