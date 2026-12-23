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

Jadawel builds a new workbook when you save. Parts that it does not read are missing from the new file, and the save dialog names them. **Keep the original file.** These are left out:

- **Rules and notes:** conditional formatting, comments and links in cells.
- **Data tools:** data validation lists and rules, pivot tables, slicers, timelines, sparklines, what-if data tables, data connections and queries, links to other workbooks.
- **Macros and objects:** macros, form controls and embedded objects.
- **Cell formatting:** diagonal borders and some other border kinds, pattern and gradient fills, double underline, superscript, subscript, shrink to fit, named cell styles and the workbook theme.
- **Sheet setup:** zoom, groups of rows and columns, tab colours, split windows, margins, paper size, headers, footers and page breaks.
- **Protection:** the protection of the workbook structure, and which cells are unlocked or have hidden formulas.
- **Properties:** some document properties and the calculation settings.

If the workbook uses any of these, do not replace the original with the copy.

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

A message box shows **Error opening**, the path of the file and the reason, in English. Jadawel does not open a window. The file may be damaged, too large (more than 64 MB without its pictures), or not a spreadsheet. Open it in the program that made it and save a copy as `.xlsx`. See [Fixing problems](11-fixing-problems.md).
