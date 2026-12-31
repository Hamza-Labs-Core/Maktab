package dev.hamzalabs.maktab.viewer

import dev.hamzalabs.maktab.core.generated.CellArea
import dev.hamzalabs.maktab.core.generated.FillWay
import dev.hamzalabs.maktab.core.generated.StudioCommand

/** A cell by its place, from 0. */
data class CellPlace(val row: Int, val col: Int)

/** The first cells of a filling, both corners included. */
data class CellRange(val from: CellPlace, val to: CellPlace) {
    /**
     * Fill from these cells to [last]. Below them the filling goes down, beside them it goes on
     * across. Null when it is neither.
     */
    fun fill(sheet: Int, last: CellPlace, series: Boolean): StudioCommand? {
        val down = last.row > to.row && last.col in from.col..to.col
        val across = last.col > to.col && last.row in from.row..to.row
        if (!down && !across) return null
        // A copy repeats the cells next to the empty ones.
        val row = if (down && !series) to.row else from.row
        val col = if (across && !series) to.col else from.col
        val area = CellArea(
            sheet = sheet.toUInt(),
            firstRow = row.toUInt(),
            firstCol = col.toUInt(),
            lastRow = (if (down) last.row else to.row).toUInt(),
            lastCol = (if (across) last.col else to.col).toUInt(),
        )
        val rows = (to.row - from.row + 1).toUInt()
        val cols = (to.col - from.col + 1).toUInt()
        return StudioCommand.FillCells(
            area,
            when {
                down && series -> FillWay.SeriesDown(rows)
                down -> FillWay.Down
                series -> FillWay.SeriesRight(cols)
                else -> FillWay.Right
            },
        )
    }

    companion object {
        private const val ROWS = 1_048_576
        private const val COLUMNS = 16_384
        private val CELL = Regex("([A-Za-z]{1,3})([0-9]{1,7})")

        /** Read a name such as `B12`. Digits of an Arabic keyboard are digits too. */
        fun cell(name: String): CellPlace? {
            val plain = name.trim().map { if (it.isDigit()) '0' + it.digitToInt() else it }.joinToString("")
            val (letters, number) = CELL.matchEntire(plain)?.destructured ?: return null
            val col = letters.uppercase(java.util.Locale.ROOT).fold(0) { sum, letter -> sum * 26 + (letter - 'A' + 1) }
            val row = number.toInt()
            return if (row in 1..ROWS && col <= COLUMNS) CellPlace(row - 1, col - 1) else null
        }

        /** Read `A1:B3`, from whichever corner it was written. One cell is a range too. */
        fun of(name: String): CellRange? {
            val ends = name.split(':')
            if (ends.size > 2) return null
            val one = cell(ends.first()) ?: return null
            val other = cell(ends.last()) ?: return null
            return CellRange(
                CellPlace(minOf(one.row, other.row), minOf(one.col, other.col)),
                CellPlace(maxOf(one.row, other.row), maxOf(one.col, other.col)),
            )
        }
    }
}
