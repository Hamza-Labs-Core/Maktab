import Foundation
import MaktabMobile

/// Decides when typed text becomes an edit. While a keyboard still composes a word, as Arabic
/// and prediction keyboards do, the text belongs to the keyboard and nothing is saved.
public struct TextInput: Sendable {
    public struct Pending: Equatable, Sendable {
        public let change: TextChange
        /// The keyboard composed it.
        public let ime: Bool
    }

    public private(set) var text: String
    /// The text that the document has.
    public private(set) var saved: String
    private var composed = false

    public init(_ text: String) {
        self.text = text
        saved = text
    }

    /// The keyboard changed the text. `composing` is true while a part of it is marked.
    /// Returns the edit to save, if the word is finished.
    public mutating func typed(_ next: String, composing: Bool) -> Pending? {
        text = next
        if composing {
            composed = true
            return nil
        }
        return pending
    }

    /// What is not saved yet, also in the middle of a word.
    public var pending: Pending? {
        textChange(before: saved, after: text).map { Pending(change: $0, ime: composed) }
    }

    /// The document took the edit and has `text` now.
    public mutating func accepted(_ text: String) {
        saved = text
        composed = false
    }

    /// The document refused the edit.
    public mutating func refused() {
        text = saved
        composed = false
    }
}

extension EditTarget {
    /// The name of a cell as in every spreadsheet, or nil for a paragraph.
    public var cellName: String? {
        guard case let .cell(_, row, col) = self else { return nil }
        var letters = ""
        var column = Int(col) + 1
        while column > 0 {
            column -= 1
            letters = String(UnicodeScalar(UInt8(65 + column % 26))) + letters
            column /= 26
        }
        return "\(letters)\(row + 1)"
    }
}
