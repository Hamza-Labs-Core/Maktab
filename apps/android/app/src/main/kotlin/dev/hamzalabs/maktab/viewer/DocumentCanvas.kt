package dev.hamzalabs.maktab.viewer

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.ColorMatrix
import android.graphics.ColorMatrixColorFilter
import android.graphics.Paint
import android.graphics.RectF
import android.view.GestureDetector
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.View
import android.widget.OverScroller
import androidx.core.graphics.withClip
import dev.hamzalabs.maktab.core.generated.DocumentInfo
import dev.hamzalabs.maktab.core.generated.InkCurve
import dev.hamzalabs.maktab.core.generated.InkFitter
import dev.hamzalabs.maktab.core.generated.InkStroke
import dev.hamzalabs.maktab.core.generated.MobileException
import dev.hamzalabs.maktab.ink.MotionPen
import dev.hamzalabs.maktab.ink.penSamples
import kotlin.math.max
import kotlin.math.min

/**
 * The paper: tiles, pen strokes and the gestures that move them. Its coordinates are physical,
 * so a page looks the same when the app around it is mirrored for Arabic.
 */
@SuppressLint("ViewConstructor")
class DocumentCanvas(context: Context, private val model: ViewerModel) : View(context) {
    private var layout = PageLayout(emptyList(), 0.0)
    private var pages = emptyList<Int>()
    private var camera: Camera? = null
    private var limits = 0.1f..8f
    private val scroller = OverScroller(context)
    private val place = RectF()
    private val target = RectF()

    private val tilePaint = Paint(Paint.FILTER_BITMAP_FLAG)
    private val paperPaint = Paint()
    private val inkPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeCap = Paint.Cap.ROUND
    }

    /** Show pages dark. Files, copies and prints keep their real colours. */
    var darkPages = false
        set(value) {
            if (field == value) return
            field = value
            tilePaint.colorFilter = if (value) DARK else null
            invalidate()
        }
    var penMode = false
    /** One surface alone, as with sheets, or null for all pages below each other. */
    var only: Int? = null
        set(value) {
            if (field == value) return
            field = value
            camera = null
            arrange()
        }
    var onPage: (Int) -> Unit = {}
    var onRefused: (MobileException) -> Unit = {}

    private class Writing(val page: Int, val fitter: InkFitter) {
        val settled = mutableListOf<InkCurve>()
        var open: InkCurve? = null
    }

    private var writing: Writing? = null

    private val density = resources.displayMetrics.density

    private val scales = ScaleGestureDetector(context, object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
        override fun onScale(detector: ScaleGestureDetector): Boolean {
            val now = camera ?: return false
            move(now.zoomed(detector.scaleFactor, detector.focusX, detector.focusY, limits), ask = false)
            return true
        }

        override fun onScaleEnd(detector: ScaleGestureDetector) = ask()
    })

    private val gestures = GestureDetector(context, object : GestureDetector.SimpleOnGestureListener() {
        override fun onDown(event: MotionEvent): Boolean {
            scroller.forceFinished(true)
            return true
        }

        override fun onScroll(first: MotionEvent?, now: MotionEvent, dx: Float, dy: Float): Boolean {
            camera?.let { move(it.copy(x = it.x + dx, y = it.y + dy)) }
            return true
        }

        override fun onFling(first: MotionEvent?, now: MotionEvent, vx: Float, vy: Float): Boolean {
            val at = camera ?: return false
            val right = max(0.0, layout.width * at.scale - width).toInt()
            val bottom = max(0.0, layout.height * at.scale - height).toInt()
            scroller.fling(at.x.toInt(), at.y.toInt(), -vx.toInt(), -vy.toInt(), min(0, at.x.toInt()), max(right, at.x.toInt()), 0, bottom)
            postInvalidateOnAnimation()
            return true
        }

        override fun onDoubleTap(event: MotionEvent): Boolean {
            val at = camera ?: return false
            val factor = if (at.scale > fit() * 1.3f) fit() / at.scale else 2f
            move(at.zoomed(factor, event.x, event.y, limits))
            return true
        }
    })

    private var shown: DocumentInfo? = null

    /** The model changed: new pages are laid out, and new tiles or strokes are drawn. */
    fun follow(info: DocumentInfo, @Suppress("UNUSED_PARAMETER") frame: Int, @Suppress("UNUSED_PARAMETER") strokes: Int) {
        if (shown != info) {
            shown = info
            arrange()
        }
        invalidate()
    }

    override fun onSizeChanged(w: Int, h: Int, oldW: Int, oldH: Int) = arrange()

    /** The document has more pages, or another one is shown. */
    private fun arrange() {
        val surfaces = model.info.surfaces
        pages = only?.let(::listOf)?.filter { it < surfaces.size } ?: surfaces.indices.toList()
        layout = PageLayout(pages.map { PageSize(surfaces[it].width, surfaces[it].height) }, GAP)
        if (width == 0 || height == 0 || layout.count == 0) return
        val largest = pages.minOf { surfaces[it].maxZoomMilli.toInt() } / 1000f
        val start = fit()
        limits = min(start, largest) * 0.5f..max(start, min(largest, density * MAX_ZOOM))
        val first = surfaces[pages[0]]
        val at = camera ?: Camera(start.coerceIn(limits), if (first.rtl && first.sheet) Float.MAX_VALUE else 0f, 0f)
        move(at)
    }

    /** The scale to start with: a page as wide as the view, a sheet at a readable size. */
    private fun fit(): Float {
        val surface = model.info.surfaces[pages[0]]
        val wide = (width / layout.width).toFloat()
        return if (surface.sheet) max(wide, density * SHEET_ZOOM) else wide
    }

    private fun move(to: Camera, ask: Boolean = true) {
        camera = to.within(layout, width, height)
        invalidate()
        if (ask) ask()
    }

    private fun ask() {
        val at = camera ?: return
        val visible = at.visible(layout, width, height)
        pages.getOrNull(at.page(layout, height))?.let(onPage)
        model.show(Wish(at.zoomMilli, visible.map { it.copy(page = pages[it.page]) }))
    }

    override fun computeScroll() {
        if (scroller.computeScrollOffset()) {
            camera?.let { move(it.copy(x = scroller.currX.toFloat(), y = scroller.currY.toFloat())) }
            postInvalidateOnAnimation()
        }
    }

    // ---- Touch ----

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (penMode && event.pointerCount == 1 && write(event)) return true
        // A second finger means that the page is to be moved, not written on.
        writing?.let { drop() }
        scales.onTouchEvent(event)
        if (!scales.isInProgress) gestures.onTouchEvent(event)
        return true
    }

    private fun write(event: MotionEvent): Boolean {
        val at = camera ?: return false
        if (event.actionMasked == MotionEvent.ACTION_DOWN) {
            val slot = layout.pageAt((at.y + event.y).toDouble() / at.scale)
            // Without the frames in between, the first letters after a pause look cut.
            requestUnbufferedDispatch(event)
            writing = Writing(slot, InkFitter(INK_TOLERANCE, INK_WIDTH, INK_COLOUR))
        }
        val now = writing ?: return false
        if (event.actionMasked == MotionEvent.ACTION_CANCEL) {
            drop()
            return true
        }
        val left = at.originX(layout, now.page)
        val top = at.originY(layout, now.page)
        val samples = penSamples(MotionPen(event, 0)) { x, y -> (x - left) / at.scale to (y - top) / at.scale }
        try {
            val update = now.fitter.append(samples)
            now.settled += update.settled
            now.open = update.open
            if (event.actionMasked == MotionEvent.ACTION_UP) {
                writing = null
                now.fitter.use { model.keep(pages[now.page], it.finish(), onRefused) }
            }
        } catch (error: MobileException) {
            drop()
            onRefused(error)
        }
        invalidate()
        return true
    }

    private fun drop() {
        writing?.fitter?.destroy()
        writing = null
        invalidate()
    }

    // ---- Drawing ----

    override fun onDraw(canvas: Canvas) {
        val at = camera ?: return
        val zoom = at.zoomMilli.toUInt()
        paperPaint.color = if (darkPages) DARK_PAPER else android.graphics.Color.WHITE
        for (region in at.visible(layout, width, height)) {
            val page = pages[region.page]
            val left = at.originX(layout, region.page).toFloat()
            val top = at.originY(layout, region.page).toFloat()
            val size = layout.size(region.page)
            place.set(left, top, left + (size.width * at.scale).toFloat(), top + (size.height * at.scale).toFloat())
            canvas.drawRect(place, paperPaint)
            canvas.withClip(place) {
                for (tile in model.tiles.page(page.toUInt(), zoom)) {
                    val from = tile.place
                    val ratio = at.zoomMilli.toFloat() / from.tile.zoomMilli.toInt()
                    if (from.tile.zoomMilli == zoom) {
                        canvas.drawBitmap(tile.picture, left + from.x.toInt(), top + from.y.toInt(), tilePaint)
                    } else {
                        val x = left + from.x.toInt() * ratio
                        val y = top + from.y.toInt() * ratio
                        target.set(x, y, x + from.width.toInt() * ratio, y + from.height.toInt() * ratio)
                        canvas.drawBitmap(tile.picture, null, target, tilePaint)
                    }
                }
                for (stroke in model.strokes) {
                    if (stroke.surface.toInt() == page) draw(canvas, stroke.stroke.curves, stroke.stroke, left, top, at.scale)
                }
                writing?.takeIf { it.page == region.page }?.let {
                    draw(canvas, it.settled + listOfNotNull(it.open), null, left, top, at.scale)
                }
            }
        }
    }

    private fun draw(canvas: Canvas, curves: List<InkCurve>, stroke: InkStroke?, left: Float, top: Float, scale: Float) {
        val colour = (stroke?.color ?: INK_COLOUR).toInt() or OPAQUE
        inkPaint.color = colour
        inkPaint.colorFilter = if (darkPages) DARK else null
        for (curve in curves) {
            var fromX = curve.x0
            var fromY = curve.y0
            for (step in 1..STEPS) {
                val t = step.toFloat() / STEPS
                val s = 1 - t
                val x = s * s * s * curve.x0 + 3 * s * s * t * curve.x1 + 3 * s * t * t * curve.x2 + t * t * t * curve.x3
                val y = s * s * s * curve.y0 + 3 * s * s * t * curve.y1 + 3 * s * t * t * curve.y2 + t * t * t * curve.y3
                inkPaint.strokeWidth = (curve.widthStart * s + curve.widthEnd * t) * scale
                canvas.drawLine(left + fromX * scale, top + fromY * scale, left + x * scale, top + y * scale, inkPaint)
                fromX = x
                fromY = y
            }
        }
    }

    private companion object {
        /** Points between two pages. */
        const val GAP = 10.0
        const val SHEET_ZOOM = 0.9f
        const val MAX_ZOOM = 8f
        const val STEPS = 8
        const val INK_TOLERANCE = 0.35f
        const val INK_WIDTH = 1.8f
        const val INK_COLOUR = 0x2B2A6Bu
        const val OPAQUE = 0xFF shl 24
        val DARK_PAPER = 0xFF1C1A1B.toInt()

        /**
         * Turns light into dark and leaves every hue as it was: 255 minus the colour turned
         * halfway round. White paper becomes the dark ground of the app and not pure black.
         */
        val DARK = ColorMatrixColorFilter(
            ColorMatrix(
                floatArrayOf(
                    0.511f, -1.273f, -0.128f, 0f, 255f,
                    -0.383f, -0.387f, -0.130f, 0f, 255f,
                    -0.381f, -1.279f, 0.765f, 0f, 255f,
                    0f, 0f, 0f, 1f, 0f,
                ),
            ),
        )
    }
}
