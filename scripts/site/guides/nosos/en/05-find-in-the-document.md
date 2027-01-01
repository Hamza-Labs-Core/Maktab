# Find in the document

## Search

1. Press <kbd>Ctrl+F</kbd>, or click **Find in document** in the **More** row. A search box opens over the page.
2. Type the words, then press <kbd>Enter</kbd>.
3. Press <kbd>Enter</kbd> or <kbd>F3</kbd> for the next match. Press <kbd>Shift+Enter</kbd> or <kbd>Shift+F3</kbd>, or click **Previous match** for the one before.
4. The box shows which match you are on, like `2 / 7`.
5. Press <kbd>Esc</kbd> or click **Close the search** to close the box.

## What the search covers

The search goes through the body, the tables, the headers, the footers, the footnotes, the endnotes and the comments.

- A match in the body or in a table is selected. You can type to replace it.
- A match in a header, a footer, a note or a comment cannot hold the caret. Nosos shows its page and marks the match there. The caret stays where it was, and typing changes nothing. Click in the text to go on writing.

## Writing the search

You do not need to write the text exactly as it appears:

- Capital letters and small letters are the same.
- Arabic diacritics and tatweel are ignored. The different forms of alef and yeh count as one letter, and so do teh marbuta and heh.
- Eastern Arabic digits and Western digits are the same: `٢٠٢٦` finds `2026`.

To search for exactly what you typed, click **Exact match** in the search box. To leave out words that only contain it, click **Whole words**.

## Search with a pattern

Click **Search options** in the search box and choose **Wildcards** or **Regex**. Choose **Words** to go back to plain words. **Exact match** and **Whole words** work with patterns too.

These are the wildcards of Word:

| Type | To find |
|---|---|
| `?` | Any one character: `c?t` finds cat and cut |
| `*` | Any text in the same line: `s*d` finds sad and started |
| `[abc]`, `[a-z]` | One of these characters |
| `[!abc]` | One character that is none of these |
| `{3}`, `{2,}`, `{2,4}` | The character or group before it, that many times |
| `@` | The character or group before it, once or more |
| `<`, `>` | The beginning and the end of a word |
| `(text)` | A group, to use again when you replace |
| `^t`, `^l`, `\?` | A tab, a line break, and a sign that would be a wildcard |

Regex reads regular expressions: `\d` is a digit, `\w` a letter or digit, `\s` a space, `\b` the edge of a word, `.` any character, `+` once or more, `^` and `$` the start and end of a paragraph. Put a bar between two choices. Digits and letters can be Arabic. Expressions that look around or repeat what a group found are not supported.

A pattern stays inside one paragraph. A very costly pattern stops in a long paragraph, and Nosos tells you so. **Replace all** then changes nothing, anywhere in the document.

## Search by formatting

**Search options** also has **Formatting to find**. Choose a paragraph or text style, a font, a size, a color, a highlight, or bold, italic and underline. Click one of these three once for text that has it, and once more for text that does not. Leave the words empty to find all text that looks so. **Clear** takes the conditions away.

**Next match** then looks in the body and in tables. **Replace all** covers headers and footers too.

## Replace

1. Press <kbd>Ctrl+H</kbd>, or click **Show replace** in the search box. A second field opens under the first.
2. Type the new text under **Replace with**. Leave it empty to delete what is found.
3. Click **Replace**, or press <kbd>Enter</kbd> in that field, to replace the marked match and go to the next one.
4. Click **Replace all** to replace every match. Nosos tells you how many it replaced. One <kbd>Ctrl+Z</kbd> takes all of it back.

To use a group of a pattern again, write `\1` for the first one and `\2` for the second. To turn `Ann Lee` into `Lee, Ann`, choose **Wildcards**, find `(<[A-Z][a-z]@>) (<[A-Z][a-z]@>)` and replace it with `\2, \1`. All that was found is `^&` with wildcards and `$&` with regex. If the pattern has no group with that number, Nosos says so and replaces nothing. With regex, write `$$` for a dollar sign.

A pattern finds whole letters only. It never stops between a letter and its vowel mark or accent, or inside an emoji made of several parts.

The new text takes the look of the text it replaces. To give it another one, click **Search options** and fill in **Formatting to apply**. **Clear text formatting first** takes away what was set beside the style. Leave **Replace with** empty to change the look and keep the text. **Replace all** also changes headers and footers. A match in a note or a comment stays as it is, and Nosos tells you so.

## Copy a match

Press <kbd>Ctrl+C</kbd> to copy the selected or marked match to the clipboard.

## Find a command instead

The command field looks for commands, not text. Press <kbd>Alt+Q</kbd> to use it. See [Start here](01-start-here.md#run-any-command-by-name).
