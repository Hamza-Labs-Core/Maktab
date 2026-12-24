# Not supported yet

Jadawel does not have these features in this version.

- **Drag to fill, or fill a series.** <kbd>Ctrl+D</kbd> and <kbd>Ctrl+R</kbd> repeat cells. They do not continue 1, 2, 3 or a list of days. See [Fill down or across](07-find-and-copy.md#fill-down-or-across).
- **Paste everything of a cell.** Column widths, comments and data validation are not pasted. Conditional formatting is pasted within the same window, but not from another window or from Excel. There, add the rule again. See [Colors, bars and icons from rules](06-sort-filter-and-charts.md#colors-bars-and-icons-from-rules).
- **Print headers, footers, pictures and shapes.** Headers and footers of an `.xlsx` file stay in the copy you save, but they are not printed. A picture prints as an empty frame, as on screen. Shapes and text boxes are not printed.
- **Save as OpenDocument** (`.ods`). Saving writes `.xlsx` only. To get CSV or TSV, use export. See [Open and save](02-open-and-save.md).
- **Show a very hidden sheet.** A sheet marked very hidden in the file stays hidden.
- **Edit a workbook that is read only.** A workbook that is too large, or whose sheets are all hidden, opens for reading only.
- **Move, resize, edit or delete a chart.** You can only insert one, and undo that.
- **Change everything in an Excel file.** Jadawel does not show comments, data validation, pivot tables, sparklines and more. It keeps them in the file you save, and they follow their cells when you move them. If something has no right place any more, Jadawel names it before it saves. Read [What a saved file loses](02-open-and-save.md#what-a-saved-file-loses).
- **Macros.** They do not run. They stay in the file only if you save it as `.xlsm` or `.xltm`.
- **Accessibility tags in a PDF.** A PDF made from the print window has none.
