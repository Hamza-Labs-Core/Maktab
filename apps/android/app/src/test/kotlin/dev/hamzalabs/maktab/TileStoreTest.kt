package dev.hamzalabs.maktab

import dev.hamzalabs.maktab.core.generated.PlannedTile
import dev.hamzalabs.maktab.core.generated.TileKey
import dev.hamzalabs.maktab.viewer.TileStore
import org.junit.Assert.assertEquals
import org.junit.Test

class TileStoreTest {
    private val dropped = mutableListOf<String>()
    private val store = TileStore<String>(100) { dropped += it }

    private fun tile(col: Int, zoom: Int = 1_000, surface: Int = 0) = PlannedTile(
        TileKey(surface.toUInt(), zoom.toUInt(), col.toUInt(), 0u), 0u, 0u, 1u, 1u,
    )

    @Test
    fun oldTilesMakeRoomAndVisibleOnesStay() {
        store.put(tile(0), "a", 40, emptySet())
        store.put(tile(1), "b", 40, emptySet())
        store.put(tile(2), "c", 40, setOf(tile(0).tile))
        assertEquals(listOf("b"), dropped)
        // Three visible tiles are more than the limit, and still none of them goes.
        store.put(tile(3), "d", 40, setOf(tile(0).tile, tile(2).tile))
        assertEquals(listOf("b"), dropped)
        assertEquals(120, store.bytes)
    }

    @Test
    fun aTileThatComesAgainReplacesTheOldPicture() {
        store.put(tile(0), "a", 40, emptySet())
        store.put(tile(0), "b", 30, emptySet())
        assertEquals(listOf("a"), dropped)
        assertEquals(30, store.bytes)
    }

    @Test
    fun picturesOfAnotherZoomLieBelowUntilThePageIsComplete() {
        store.put(tile(0, 2_000), "new", 10, emptySet())
        store.put(tile(0, 1_000), "old", 10, emptySet())
        store.put(tile(0, 1_000, surface = 1), "other page", 10, emptySet())
        assertEquals(listOf("old", "new"), store.page(0u, 2_000u).map { it.picture })
        assertEquals(listOf(tile(0, 2_000).tile), store.held(0u, 2_000u))
        store.settle(0u, 2_000u)
        assertEquals(listOf("old"), dropped)
        store.clear()
        assertEquals(0, store.bytes)
        assertEquals(3, dropped.size)
    }
}
