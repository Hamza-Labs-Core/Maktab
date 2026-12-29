package dev.hamzalabs.maktab

import dev.hamzalabs.maktab.viewer.Camera
import dev.hamzalabs.maktab.viewer.PageLayout
import dev.hamzalabs.maktab.viewer.PageSize
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class GeometryTest {
    private val pages = PageLayout(List(5) { PageSize(600.0, 800.0) } + PageSize(300.0, 400.0), 10.0)

    @Test
    fun pagesStandBelowEachOtherAndInTheMiddle() {
        assertEquals(600.0, pages.width, 0.0)
        assertEquals(5 * 810.0 + 400.0, pages.height, 0.0)
        assertEquals(150.0, pages.left(5), 0.0)
        assertEquals(0, pages.pageAt(-50.0))
        assertEquals(0, pages.pageAt(805.0))
        assertEquals(1, pages.pageAt(810.0))
        assertEquals(5, pages.pageAt(1e9))
    }

    @Test
    fun theViewNeverLeavesThePaper() {
        val far = Camera(2f, 1e6f, -40f).within(pages, 1000, 1500)
        assertEquals(200f, far.x, 0f)
        assertEquals(0f, far.y, 0f)
        // Smaller than the view: centred, so the corner is outside.
        assertEquals(-200f, Camera(1f, 70f, 0f).within(pages, 1000, 1500).x, 0f)
    }

    @Test
    fun aPinchKeepsThePointUnderTheFingers() {
        val before = Camera(1f, 100f, 900f)
        val after = before.zoomed(2.5f, 300f, 400f, 0.5f..8f)
        assertEquals((before.x + 300f) / before.scale, (after.x + 300f) / after.scale, 1e-3f)
        assertEquals((before.y + 400f) / before.scale, (after.y + 400f) / after.scale, 1e-3f)
        assertEquals(8f, before.zoomed(100f, 0f, 0f, 0.5f..8f).scale, 0f)
    }

    @Test
    fun onlyVisiblePartsAreAskedForAndTheMiddlePageIsFirst() {
        val camera = Camera(1f, 0f, 700f)
        val seen = camera.visible(pages, 600, 1000)
        assertEquals(listOf(1, 0, 2), seen.map { it.page })
        val (middle, above, below) = seen
        assertEquals(700, above.y)
        assertTrue(above.height in 100..101)
        assertEquals(0, middle.y)
        assertTrue(middle.height in 800..801)
        assertEquals(1000 - (2 * 810 - 700), below.height)
        assertTrue(PageLayout(emptyList(), 1.0).let { Camera(1f, 0f, 0f).visible(it, 10, 10) }.isEmpty())
    }

    @Test
    fun theFirstAndTheLastPageAreNamedAtTheEnds() {
        assertEquals(0, Camera(1f, 0f, 0f).page(pages, 1000))
        assertEquals(2, Camera(1f, 0f, 1725f).page(pages, 1000))
        assertEquals(5, Camera(1f, 0f, 3450f).page(pages, 1000))
        // Everything is in view.
        assertEquals(0, Camera(0.1f, 0f, -200f).page(pages, 1000))
    }
}
