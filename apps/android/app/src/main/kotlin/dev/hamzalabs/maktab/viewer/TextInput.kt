package dev.hamzalabs.maktab.viewer

import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import dev.hamzalabs.maktab.core.generated.TextChange
import dev.hamzalabs.maktab.core.generated.textChange

/**
 * Decides when typed text becomes an edit. While a keyboard still composes a word, as Arabic
 * and prediction keyboards do, the text belongs to the keyboard and nothing is saved.
 */
class TextInput(initial: String) {
    var value = TextFieldValue(initial, TextRange(initial.length))
        private set
    /** The text that the document has. */
    var saved = initial
        private set
    private var composed = false

    /** The keyboard changed the text. Returns the edit to save, if the word is finished. */
    fun typed(next: TextFieldValue): Pair<TextChange, Boolean>? {
        value = next
        if (next.composition != null) {
            composed = true
            return null
        }
        return pending()
    }

    /** What is not saved yet, also in the middle of a word. */
    fun pending(): Pair<TextChange, Boolean>? =
        textChange(saved, value.text)?.let { it to composed }

    /** The document took the edit and has [text] now. */
    fun accepted(text: String) {
        saved = text
        composed = false
    }

    /** The document refused the edit. */
    fun refused() {
        value = TextFieldValue(saved, TextRange(saved.length))
        composed = false
    }
}
