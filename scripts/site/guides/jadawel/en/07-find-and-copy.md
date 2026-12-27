# Find, replace, copy and paste

## Check spelling

Press <kbd>F7</kbd> or run **Check spelling** in the command field. Jadawel checks Arabic and English together in the active sheet’s text cells, comments, notes and chart labels. It skips formulas. For a chart label linked to a cell, correct the source cell.

The dialog announces the location and word and shows the surrounding text. Edit the suggestion and press <kbd>Enter</kbd> to **Change** it. Use <kbd>Tab</kbd> or <kbd>Shift+Tab</kbd> to reach the other actions.

- **Change all** corrects every identical word on the sheet in one undo step.
- **Ignore** skips this occurrence. **Ignore all** skips that spelling until you close the review.
- **Add to dictionary** remembers the word on this computer for Jadawel and Nosos.

Press <kbd>Esc</kbd> to stop. Corrections stay in the workbook as ordinary text. Use **Undo** or **Redo** after closing the dialog. Dictionary additions are separate from workbook edits.

## Find in a sheet

1. Press <kbd>Ctrl+F</kbd>, or run **Find in sheet** from the command field.
2. Type what you look for. The first match is selected as you type.
3. Press <kbd>F3</kbd> or <kbd>Enter</kbd> for the next match. Hold <kbd>Shift</kbd> to go back.
4. Press <kbd>Esc</kbd> to close the search box.

The search box also has buttons for **Previous match**, **Next match**, **Replace** and **Close find**. It shows which match is selected and how many there are, such as `2 / 17`.

- The search looks in the sheet that is open. When you switch sheets, the search starts again there. Turn on **All sheets** to go on in the other sheets.
- When you change a cell, the matches are found again.
- A `+` after the count means that more matches may follow while the sheet is still being read.
- **Save**, **Bold**, **Italic** and the command field work while you type in the search box. Other keys go to the text you type.

The second row of the box has five options:

| Option | What it does |
| --- | --- |
| **Match case** | “Red” and “red” are different |
| **Whole cell** | The cell has this text and nothing else |
| **Look in formulas** | Look in what was typed, such as `=SUM(A1:A5)`, not in the result |
| **Match Arabic marks and hamza** | Off: “احمد” finds “أحمد” and “أَحْمَد”. On: only the same letters and marks |
| **All sheets** | Go on in the other sheets, and replace in all of them |

## Replace

1. Press <kbd>Ctrl+H</kbd>, or run **Find and replace** from the command field.
2. Type what you look for, then what to put in its place. Leave the second field empty to remove the text.
3. Press **Replace** to change the selected match and go to the next one, or **Replace all** to change every match.

**Replace all** is one step: one <kbd>Ctrl+Z</kbd> brings everything back. If a change is too large to be undone, Jadawel says so and does not make it.

- To change formulas, turn on **Look in formulas**. A formula that would no longer be valid stays as it was.
- The result of a formula cannot be replaced. The box says how many cells stayed as they were.
- A number, percentage or date changes only if it then shows exactly what you asked for. Otherwise it stays as it was.
- A text can become a number or a date, as if you typed it: remove `SAR` from `SAR 1,500`. Phone numbers and codes, such as `0501234567` or `007`, stay text.
- Rows hidden by a filter and hidden sheets are not changed.
- A cell keeps its format, unless the new number needs another one. If you typed `10:00` in an empty cell, replacing `10` with `30` shows `30:00`. A clock format you chose yourself stays in place. A text with several fonts keeps them.

## Copy and paste

1. Select the cells and press <kbd>Ctrl+C</kbd>.
2. Select the cell where the copy starts. It can be on another sheet or in another Jadawel window.
3. Press <kbd>Ctrl+V</kbd>.

Values, formulas, formats, merged cells and the rules of conditional formatting are pasted together. References such as `A1` in a formula move with the cells. References with `$` stay. One undo takes the whole paste back.

- Press <kbd>Ctrl+Shift+V</kbd> to paste values only. The destination keeps its formatting rules.
- To copy only the formats, see [Copy formatting to other cells](04-format-cells.md#copy-formatting-to-other-cells).
- To repeat the copy, select an area that is a whole number of times larger, such as four rows for a copy of two.
- The cells get the rules of the copied cells and lose their own. A copy from another window or program brings no rules, and the cells keep theirs. See [Change or remove rules](06-sort-filter-and-charts.md#change-or-remove-rules).
- [Several areas](03-enter-and-edit.md#select-several-areas) can be copied together if they are in the same rows or the same columns. They are pasted next to each other, without the cells between them.
- Rows hidden by a filter are not copied, and pasting does not change them.
- You can also paste in another program. It gets the text, and a table with formats if it can use one.

The same commands are in the command field, on the toolbar of a wide window and in the **Structure** tab of the sheet panel.

A selection of more than 250,000 cells or 16 MiB is cut short. Jadawel says: “The selection is too large. Only … cells were copied.” The numbers are rows × columns.

## Paste from another program

- **Excel for Windows:** values, formulas and formats.
- **Excel for Mac, LibreOffice and web pages:** values and formats.
- **Google Sheets:** values, formats and some formulas.
- **Plain text:** each tab starts a new column and each line a new row.

Jadawel turns shown text into a number or a date only when it is sure what it means. Otherwise the text stays as it was shown.

If a formula cannot work in its new place, its result is pasted instead, and a line at the bottom of the grid says so. This happens when a formula needs another sheet of its own workbook, for example.

## Move cells

1. Select the cells and press <kbd>Ctrl+X</kbd>. The status bar shows which cells are cut.
2. Select the cell where they go, and press <kbd>Ctrl+V</kbd>.

Within the same workbook, editable conditional formatting rules move with the cut cells, even to another sheet. The rest of each range keeps its rule. Rules that Jadawel cannot edit stay in place. One undo restores the cells and their rules.

Formulas, names and charts that use the cells follow them. Press <kbd>Esc</kbd> before you paste to cancel. If you change the workbook in between, the cells are copied instead and the originals stay.

## Fill down or across

1. Select the cells you want to repeat together with the cells to fill.
2. Press <kbd>Ctrl+D</kbd> to repeat the first row downwards, or <kbd>Ctrl+R</kbd> to repeat the first column across. In a right-to-left sheet, <kbd>Ctrl+R</kbd> fills to the left.

If you select only one row, <kbd>Ctrl+D</kbd> fills it from the row above. If you select only one column, <kbd>Ctrl+R</kbd> fills it from the column before it.

If you select a whole column, it is filled down to the last row that has something in it.

## Fill Series

Type January or محرم and drag the corner handle down or across. Or select the seed and destination, press <kbd>Ctrl+Shift+D</kbd> and use <kbd>Tab</kbd> and <kbd>Space</kbd> to choose rows or columns and a type. Linear adds the step, Growth multiplies. Trends fit the leading numbers and replace them with the fitted values. The optional stop is inclusive.

For dates choose days, working days, months or years. Enter a limit as YYYY-MM-DD. Working days skip Friday and Saturday in Arabic or Saturday and Sunday in English. Change Weekend to override it.

For AutoFill, edit My lists and choose Save lists. Separate items with commas and lists with semicolons. Remove a list and save to delete it locally.

## When nothing is pasted

- “Nothing to paste.” The clipboard is empty, or holds something that is not cells or text, such as a picture.
- “Could not paste. The clipboard is not available right now.” Another program is using the clipboard or does not answer. Try again.
- “The sheet changed after these cells were copied, so their formulas or formatting rules no longer fit. Copy them again, or paste only their values.”
- “We can't do that to a merged cell.” The paste would split a merged cell. Choose another place, or run **Unmerge** on that cell first.

## Jump to a cell

1. Click the name box at the start of the formula bar, or press <kbd>F5</kbd> or <kbd>Ctrl+G</kbd>.
2. Type where to go.
3. Press <kbd>Enter</kbd>. <kbd>Esc</kbd> leaves you where you were.

| Type | To go to |
| --- | --- |
| `AZ4000` | A cell |
| `B2:D20`, `B:D` or `2:20` | A range, whole columns or whole rows, and select them |
| `A1:A5,C3` | [Several areas](03-enter-and-edit.md#select-several-areas), and select them together |
| `Prices!B2` | A cell of another sheet |
| `Rates` | A name in the workbook that stands for cells |
| `Table1` | The data of a table, without its headings and totals |
| `Prices` | A sheet |

The names, tables and sheets are listed under the box and narrow down as you type. Click one, or choose it with the arrow keys and press <kbd>Enter</kbd>. Capitals make no difference, and Arabic digits work too.

- When the selected cells have a name, the box shows it instead of the address.
- Hidden rows and columns at the edge of a range are not selected. If all of it is hidden, you stay where you are.
- Several areas have to be on the same sheet.
- You cannot create a name here. In Excel, typing a new name in this box gives it to the selected cells; Jadawel only goes to names that are in the workbook.

Or use the keys:

- Press <kbd>Ctrl+Home</kbd> for `A1`.
- Press <kbd>Ctrl+End</kbd> for the last cell with data.
- Hold <kbd>Ctrl</kbd> and press an arrow key to jump to the edge of the filled cells.

## Select cells of one kind

Press <kbd>F5</kbd>, then <kbd>Tab</kbd> for **Special** or <kbd>Tab</kbd> twice for **Recent**. Use ↑ and ↓, then <kbd>Enter</kbd>. The last ten distinct destinations include the sheet name, so you can return from another sheet. They stay in this window only. For example, try `الأسعار!C٥`, switch sheets, then choose it under **Recent**.

Open the command field with <kbd>Ctrl+Shift+K</kbd> and type “special”. Then choose what to select:

| Command | What it selects |
| --- | --- |
| **Go to special: blank cells** | Cells with nothing in them, up to the last filled row and column |
| **Go to special: constants** | Numbers, text and dates that were typed |
| **Go to special: formulas** | Formulas, and the cells that they fill |
| **Go to special: errors** | Cells that show an error, such as `#N/A` |
| **Go to special: visible cells only** | All cells, without hidden rows and columns. Or press <kbd>Alt+;</kbd> (<kbd>Option+;</kbd> on a Mac) |
| **Go to special: last cell** | The last cell with data |
| **Go to special: Comments and notes** | Cells with notes or threaded comments in the opened workbook |
| **Go to special: Conditional formats** | Cells covered by a formatting rule, even when its condition is false |
| **Go to special: Data validation** | Cells with an entry rule, including empty cells |
| **Go to special: Current region** | The block around the active cell bounded by empty rows and columns |

- Select a range first to look only there. If one cell is selected, the whole sheet counts.
- Hidden rows and columns are always left out.
- To copy a range without its hidden rows and columns, select it, press <kbd>Alt+;</kbd> and then <kbd>Ctrl+C</kbd>.
- What you type goes into the active cell only, not into all of them.
- If the cells are in more than 5,000 separate places, Jadawel asks you to select a smaller range.

What you can do with them is in [Select several areas](03-enter-and-edit.md#select-several-areas).

More keys are in [Keyboard shortcuts](09-keyboard-shortcuts.md).

## Paste Special

Copy cells, select the first destination cell and press <kbd>Ctrl+Alt+V</kbd>. Use the arrow keys to choose what to paste. Press <kbd>Tab</kbd> to choose an operation or toggle **Skip blanks** and **Transpose** with <kbd>Space</kbd>. Press <kbd>Enter</kbd> to paste or <kbd>Esc</kbd> to cancel.

**Divide** divides the destination by the copied number. **Paste link** follows changes in the source workbook’s cells. **Paste as picture** inserts a static snapshot.
