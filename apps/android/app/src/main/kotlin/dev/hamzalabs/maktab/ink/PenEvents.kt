package dev.hamzalabs.maktab.ink

import android.view.MotionEvent
import dev.hamzalabs.maktab.core.generated.InkSample

/** Reads one place of a touch: where, how hard, how tilted and when. */
interface PenReader {
    val history: Int
    fun x(at: Int): Float
    fun y(at: Int): Float
    fun pressure(at: Int): Float
    fun tilt(at: Int): Float
    fun time(at: Int): Long
}

/**
 * Every place between two frames, the oldest first and the newest last. The digitizer reports
 * several of them in one event, and without them fast letters get corners.
 */
fun penSamples(pen: PenReader, place: (Float, Float) -> Pair<Float, Float>): List<InkSample> =
    (0..pen.history).map { at ->
        val (x, y) = place(pen.x(at), pen.y(at))
        InkSample(x, y, pen.pressure(at).coerceIn(0f, 1f), pen.tilt(at), pen.time(at).toULong())
    }

/** The first finger or the pen of a [MotionEvent]. */
class MotionPen(private val event: MotionEvent, private val pointer: Int) : PenReader {
    override val history get() = event.historySize

    override fun x(at: Int) = if (at < history) event.getHistoricalX(pointer, at) else event.getX(pointer)
    override fun y(at: Int) = if (at < history) event.getHistoricalY(pointer, at) else event.getY(pointer)
    override fun time(at: Int) = if (at < history) event.getHistoricalEventTime(at) else event.eventTime

    override fun pressure(at: Int) = when {
        // A finger has no pressure that means anything.
        event.getToolType(pointer) != MotionEvent.TOOL_TYPE_STYLUS -> 0.5f
        at < history -> event.getHistoricalPressure(pointer, at)
        else -> event.getPressure(pointer)
    }

    override fun tilt(at: Int) =
        if (at < history) event.getHistoricalAxisValue(MotionEvent.AXIS_TILT, pointer, at)
        else event.getAxisValue(MotionEvent.AXIS_TILT, pointer)
}
