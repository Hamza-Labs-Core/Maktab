# Open and save

## Open a file

Double-click the file, or drop it on the Jadawel shortcut. Jadawel reads `.xlsx`, `.ods`, `.csv` and `.tsv` files.

The file you open is never changed. Jadawel always writes a new file.

## Read only

Some files open for reading only. A line at the bottom of the grid says why:

- **Read only: this workbook is too large to edit in Jadawel.** The workbook has more than 500,000 cells, or it was too large to load in full.
- **Read only: every sheet in this workbook is hidden.**

In a read-only workbook you can look, search and copy cells. You cannot change, save or export it.

## Show a hidden sheet

When a workbook has hidden sheets, the sheets pane lists **Show hidden sheets…**. Choose it, then choose a sheet name to show it. A sheet that is marked very hidden in the file stays hidden. Jadawel tells you: *Very hidden sheets can’t be shown here.*

## Save a new copy

Saving always creates a new `.xlsx` file. It never replaces the file you opened or any other file.

1. Press <kbd>Ctrl+S</kbd>, click **Save** in the title bar, or choose **File** > **Save a new copy**.
2. The **Save a new copy · XLSX** dialog shows a suggested path. Keep it or type another path that ends in `.xlsx`.
3. Choose **Save**.

After the save, the title bar shows the new file and the status bar says **Saved on this device**. The next save makes another file: Jadawel suggests the name with a number at the end.

Jadawel refuses to save in its own program folder. Choose a folder such as Documents.

### Notes before a save

- If the workbook holds something that Jadawel cannot save, the dialog says: *Jadawel cannot save everything in this workbook. The new XLSX file will not have:* and lists each kind with the names of its sheets. Scroll a long list with the mouse or with <kbd>Page Down</kbd> and <kbd>Page Up</kbd>.
- If some formulas could not be recalculated, Jadawel asks you to continue with the saved results. Choose **Use cached results** to go on, or **Cancel**.

### What the saved copy leaves out

Jadawel starts from the file you opened and changes only what you changed. What it cannot show, such as conditional formatting, comments, data validation, pivot tables, sparklines and page setup, stays in the copy.

Some things cannot stay. The save dialog names them, with their sheets:

- **Macros and digital signatures.** An `.xlsx` file cannot have macros, and a signature is only valid for the original file.
- **What points to cells that moved.** You inserted or deleted rows or columns, sorted, or cut cells and pasted them somewhere else. The copy then leaves out what Jadawel cannot adjust on that sheet: conditional formatting, data validation, comments, sparklines, page breaks, pivot tables, slicers, protected ranges, form controls and embedded objects. Undo the change and they are kept.
- **What names a sheet that you renamed or deleted,** for example a rule or a pivot table that uses its cells.
- **What Jadawel cannot read in an `.ods` file or a Strict Open XML workbook.** It builds a new workbook from these files.

**Keep the original file** if the dialog names something you need.

## Export

Export writes a file and leaves the saved state of the workbook as it was.

1. Press <kbd>Ctrl+K</kbd> and run **Export workbook or active sheet**, choose **Export** on the side rail, or choose **File** > **Export workbook or active sheet**.
2. Choose **XLSX**, **CSV** or **TSV**. The path ends in that extension.
3. Choose **Export**.

- **XLSX** writes the whole workbook, with the same limits as a saved copy. See [What the saved copy leaves out](#what-the-saved-copy-leaves-out).
- **CSV** and **TSV** write the active sheet only, as text, the way the cells show it. A CSV file separates values with commas. A TSV file separates them with tabs. Formulas, formatting and charts are not in these files. Text that starts with `=`, `+`, `-` or `@` gets a `'` in front of it, so that another program does not run it as a formula.

## Close with unsaved changes

When you close the window with changes that are not saved, Jadawel asks: *Discard unsaved changes?* Choose **Discard changes** to close, or **Cancel** to go back.

## A file does not open

A message box shows **Error opening**, the path of the file and the reason, in English. Jadawel does not open a window. The file may be damaged, too large (more than 64 MB without its pictures), or not a spreadsheet. Open it in the program that made it and save a copy as `.xlsx`. See [Fixing problems](11-fix-problems.md).
