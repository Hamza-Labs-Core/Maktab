# Enter and edit data

## Type in a cell

1. Click a cell.
2. Start typing. The text appears in the cell.
3. Press <kbd>Enter</kbd>.

Pressing <kbd>Enter</kbd> moves down one row. Pressing <kbd>Tab</kbd> moves to the next column. Hold <kbd>Shift</kbd> to go the other way.

To leave a cell without keeping what you typed, press <kbd>Esc</kbd>. <kbd>Ctrl+Z</kbd> does the same: it drops everything you typed since you opened the cell.

## Edit a cell

- Double-click the cell, or select it and press <kbd>F2</kbd>. Change the text, then press <kbd>Enter</kbd>.
- Click in the formula bar. Change the text, then press <kbd>Enter</kbd>.
- Click another cell. What you typed is kept.

## What the text becomes

- A number such as `42` or `3.5` becomes a number.
- `TRUE` or `FALSE` becomes a true or false value.
- Text that starts with `=` becomes a formula, for example `=A1*3`.
- Text that starts with `'` stays text, for example `'00123`. The apostrophe is not shown in the cell.
- A number with a leading zero, such as `00123`, stays text.
- Anything else stays text.

## Select cells

- Drag across cells.
- Hold <kbd>Shift</kbd> and press an arrow key.
- Hold <kbd>Shift</kbd> and click a cell.

On a right-to-left sheet, the left and right arrow keys follow the columns as they are shown on screen.

## Clear cells

Select the cells and press <kbd>Delete</kbd> or <kbd>Backspace</kbd>. You can also choose **Clear contents** in the **Structure** tab of the sheets pane. The values and formulas go. The formatting stays.

## Undo and redo

- Press <kbd>Ctrl+Z</kbd> to undo.
- Press <kbd>Ctrl+Y</kbd> or <kbd>Ctrl+Shift+Z</kbd> to redo.

Jadawel keeps up to 128 steps or 16 MiB of history, whichever comes first. When the history is full, a line at the bottom of the grid says: *Undo unavailable · History is limited to 128 steps or 16 MiB, whichever comes first.*

## Copy cells

Select the cells and press <kbd>Ctrl+C</kbd>. The cells go to the clipboard as text, with tabs between columns and a new line between rows. Paste them into another program.

A very large selection is cut short. Jadawel then says how many rows and columns were copied.

## A cell cannot be changed

- A read-only workbook shows a line that says why. See [Open and save](02-open-and-save.md).
- A cell can hold up to 32,767 characters.
- You cannot change one cell of an array formula. Select the whole array.
- When a change cannot be made, Jadawel shows a line at the bottom of the grid and changes nothing.
