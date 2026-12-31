import Foundation
import MaktabMobile

/// A cell by its place, from 0.
public struct CellPlace: Equatable, Sendable {
    public let row: Int
    public let col: Int

    public init(row: Int, col: Int) {
        self.row = row
        self.col = col
    }

    /// Read a name such as `B12`. Digits of an Arabic keyboard are digits too.
    public init?(_ name: String) {
        let name = name.trimmingCharacters(in: .whitespaces).uppercased()
        let letters = name.prefix { $0.isASCII && $0.isLetter }
        let digits = name.dropFirst(letters.count)
        guard (1...3).contains(letters.count), (1...7).contains(digits.count) else { return nil }
        var number = 0
        for digit in digits {
            guard let value = digit.wholeNumberValue, (0...9).contains(value) else { return nil }
            number = number * 10 + value
        }
        let column = letters.unicodeScalars.reduce(0) { $0 * 26 + Int($1.value) - 64 }
        guard (1...1_048_576).contains(number), column <= 16_384 else { return nil }
        self.init(row: number - 1, col: column - 1)
    }
}

/// The first cells of a filling, both corners included.
public struct CellRange: Equatable, Sendable {
    public let from: CellPlace
    public let to: CellPlace

    /// Read `A1:B3`, from whichever corner it was written. One cell is a range too.
    public init?(_ name: String) {
        let ends = name.split(separator: ":", omittingEmptySubsequences: false)
        guard ends.count <= 2, let first = ends.first, let last = ends.last,
              let one = CellPlace(String(first)), let other = CellPlace(String(last)) else { return nil }
        from = CellPlace(row: min(one.row, other.row), col: min(one.col, other.col))
        to = CellPlace(row: max(one.row, other.row), col: max(one.col, other.col))
    }

    /// Fill from these cells to `last`. Below them the filling goes down, beside them it goes on
    /// across. Nil when it is neither.
    public func fill(sheet: Int, to last: CellPlace, series: Bool) -> StudioCommand? {
        let down = last.row > to.row && (from.col...to.col).contains(last.col)
        let across = last.col > to.col && (from.row...to.row).contains(last.row)
        guard down || across else { return nil }
        // A copy repeats the cells next to the empty ones.
        let area = CellArea(
            sheet: UInt32(sheet),
            firstRow: UInt32(down && !series ? to.row : from.row),
            firstCol: UInt32(across && !series ? to.col : from.col),
            lastRow: UInt32(down ? last.row : to.row),
            lastCol: UInt32(across ? last.col : to.col)
        )
        let way: FillWay = switch (down, series) {
        case (true, true): .seriesDown(seeds: UInt32(to.row - from.row + 1))
        case (true, false): .down
        case (false, true): .seriesRight(seeds: UInt32(to.col - from.col + 1))
        case (false, false): .right
        }
        return .fillCells(area: area, way: way)
    }
}
