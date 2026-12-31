package dev.hamzalabs.maktab

import dev.hamzalabs.maktab.core.generated.CellArea
import dev.hamzalabs.maktab.core.generated.FillWay
import dev.hamzalabs.maktab.core.generated.StudioCommand
import dev.hamzalabs.maktab.viewer.CellPlace
import dev.hamzalabs.maktab.viewer.CellRange
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class CellRangeTest {
    @Test
    fun namesOfCellsAreReadWithTheDigitsOfBothKeyboards() {
        assertEquals(CellPlace(11, 1), CellRange.cell(" b12 "))
        assertEquals(CellPlace(11, 27), CellRange.cell("AB١٢"))
        assertEquals(CellPlace(1_048_575, 16_383), CellRange.cell("XFD1048576"))
        for (name in listOf("", "B", "12", "B0", "B-1", "XFE1", "A1048577", "ABCD1", "ب1", "A1 B2")) {
            assertNull(name, CellRange.cell(name))
        }
    }

    @Test
    fun aRangeIsReadFromWhicheverCornerItWasWritten() {
        val range = CellRange(CellPlace(0, 0), CellPlace(2, 1))
        assertEquals(range, CellRange.of("A1:B3"))
        assertEquals(range, CellRange.of("B1:A3"))
        assertEquals(CellRange(CellPlace(4, 2), CellPlace(4, 2)), CellRange.of("C5"))
        for (name in listOf("", ":", "A1:", "A1:B2:C3")) assertNull(name, CellRange.of(name))
    }

    private fun fill(cells: String, last: String, series: Boolean): StudioCommand? =
        CellRange.of(cells)!!.fill(3, CellRange.cell(last)!!, series)

    private fun area(row: Int, col: Int, lastRow: Int, lastCol: Int) =
        CellArea(3u, row.toUInt(), col.toUInt(), lastRow.toUInt(), lastCol.toUInt())

    @Test
    fun cellsAreFilledTowardsTheLastOne() {
        assertEquals(StudioCommand.FillCells(area(1, 0, 9, 1), FillWay.Down), fill("A1:B2", "B10", false))
        assertEquals(StudioCommand.FillCells(area(0, 0, 9, 1), FillWay.SeriesDown(2u)), fill("A1:B2", "A10", true))
        assertEquals(StudioCommand.FillCells(area(0, 1, 1, 5), FillWay.Right), fill("A1:B2", "F2", false))
        assertEquals(StudioCommand.FillCells(area(0, 0, 1, 5), FillWay.SeriesRight(2u)), fill("A1:B2", "F1", true))
        // Neither below nor beside, and nothing to fill.
        for (last in listOf("F10", "A1", "B2")) assertNull(last, fill("A1:B2", last, true))
    }
}
