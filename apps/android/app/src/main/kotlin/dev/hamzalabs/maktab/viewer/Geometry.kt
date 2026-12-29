package dev.hamzalabs.maktab.viewer

import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/** A page in points. */
data class PageSize(val width: Double, val height: Double)

/** A part of a page in pixels of that page. */
data class PageRegion(val page: Int, val x: Int, val y: Int, val width: Int, val height: Int)

/** Where pages stand: below each other and centred, or one alone. */
class PageLayout(private val pages: List<PageSize>, private val gap: Double) {
    private val tops = DoubleArray(pages.size)
    val width: Double = pages.maxOfOrNull { it.width } ?: 0.0
    val height: Double

    init {
        var top = 0.0
        pages.forEachIndexed { index, page ->
            tops[index] = top
            top += page.height + gap
        }
        height = max(0.0, top - gap)
    }

    val count get() = pages.size

    fun size(page: Int) = pages[page]
    fun left(page: Int) = (width - pages[page].width) / 2
    fun top(page: Int) = tops[page]

    /** The page at [y] points, or the nearest one. */
    fun pageAt(y: Double): Int {
        val found = tops.binarySearch(y)
        return (if (found >= 0) found else -found - 2).coerceIn(0, max(0, count - 1))
    }
}

/** What is seen: [scale] pixels for a point, and the corner of the view on the drawing. */
data class Camera(val scale: Float, val x: Float, val y: Float) {
    /** The scale as the core counts it. Tiles are drawn for whole steps only. */
    val zoomMilli: Int get() = (scale * 1000).roundToInt()

    /** Keep the drawing in the view, and centre it where it is smaller. */
    fun within(layout: PageLayout, viewWidth: Int, viewHeight: Int): Camera = copy(
        x = hold(x, layout.width * scale, viewWidth),
        y = hold(y, layout.height * scale, viewHeight),
    )

    /** Scale by [factor] so that the point under the fingers stays there. */
    fun zoomed(factor: Float, focusX: Float, focusY: Float, limits: ClosedFloatingPointRange<Float>): Camera {
        val next = (scale * factor).coerceIn(limits)
        val ratio = next / scale
        return Camera(next, (x + focusX) * ratio - focusX, (y + focusY) * ratio - focusY)
    }

    /** The corner of a page in the view. Whole pixels keep text sharp. */
    fun originX(layout: PageLayout, page: Int) = (layout.left(page) * scale - x).roundToInt()
    fun originY(layout: PageLayout, page: Int) = (layout.top(page) * scale - y).roundToInt()

    /** The page to name: the first one at the top of the paper, and the last one at its end. */
    fun page(layout: PageLayout, viewHeight: Int): Int {
        val rest = layout.height * scale - viewHeight
        return if (rest <= 0) 0 else layout.pageAt(layout.height * (y / rest).coerceIn(0.0, 1.0))
    }

    /** What is visible of each page, the page in the middle of the view first. */
    fun visible(layout: PageLayout, viewWidth: Int, viewHeight: Int): List<PageRegion> {
        if (layout.count == 0 || viewWidth <= 0 || viewHeight <= 0) return emptyList()
        val first = layout.pageAt(y.toDouble() / scale)
        val last = layout.pageAt((y.toDouble() + viewHeight) / scale)
        val middle = layout.pageAt((y.toDouble() + viewHeight / 2) / scale)
        return (first..last).sortedBy { kotlin.math.abs(it - middle) }.mapNotNull { page ->
            val left = originX(layout, page)
            val top = originY(layout, page)
            val size = layout.size(page)
            val fromX = max(0, -left)
            val fromY = max(0, -top)
            val toX = min((size.width * scale).toInt() + 1, viewWidth - left)
            val toY = min((size.height * scale).toInt() + 1, viewHeight - top)
            if (toX <= fromX || toY <= fromY) null
            else PageRegion(page, fromX, fromY, toX - fromX, toY - fromY)
        }
    }

    private companion object {
        fun hold(at: Float, length: Double, view: Int): Float =
            if (length <= view) ((length - view) / 2).toFloat()
            else at.coerceIn(0f, (length - view).toFloat())
    }
}
