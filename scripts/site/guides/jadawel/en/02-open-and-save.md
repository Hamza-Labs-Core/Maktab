# Open and save

## Open a file

Double-click the file, or drop it on the Jadawel shortcut. Jadawel reads `.xlsx`, `.ods`, `.csv` and `.tsv` files.

Opening a file does not change it. It changes only when you save.

## Read only

Some files open for reading only. A line at the bottom of the grid says why:

- **Read only: this workbook is too large to edit in Jadawel.** The workbook has more than 500,000 cells, or it was too large to load in full.
- **Read only: every sheet in this workbook is hidden.**

In a read-only workbook you can look, search and copy cells. You cannot change, save or export it.

## Show a hidden sheet

When a workbook has hidden sheets, the sheets pane lists **Show hidden sheets…**. Choose it, then choose a sheet name to show it. A sheet that is marked very hidden in the file stays hidden. Jadawel tells you: *Very hidden sheets can’t be shown here.*

## Save

Press <kbd>Ctrl+S</kbd>, or click **Save** in the title bar. Jadawel writes to the open `.xlsx` file. It writes the new version beside the file, checks it, and only then puts it in place of the old one. The status bar then says **Saved on this device**.

A new workbook, a `.csv` file and a `.tsv` file have no `.xlsx` file yet, so the **Save as a new XLSX file** dialog opens.

A question opens first in these cases:

- **The file would lose something.** The question lists it, with the names of its sheets. After you replace the file, Jadawel asks again only when a later save would lose something more.
- **Some formulas could not be recalculated.** Their saved results may be out of date.
- **Another program changed the file after you opened it.** Replacing the file discards those changes.

**Save a copy** keeps the file and asks for a new name. **Replace anyway** writes over the file. **Cancel** goes back.

If the file cannot be replaced, a message says why. It can be read-only, open in another program or have more than one name on the disk. Save a copy instead.

### Files that Jadawel never writes over

Jadawel saves `.xlsx` files only. Files with macros (`.xlsm`), templates (`.xltx`, `.xltm`) and OpenDocument files (`.ods`) stay as they are. <kbd>Ctrl+S</kbd> says so and offers **Save a copy**.

## Save as

1. Press <kbd>Ctrl+Shift+S</kbd> or <kbd>F12</kbd>, or choose **File** > **Save as**.
2. The **Save as a new XLSX file** dialog shows a suggested path. Keep it or type another path that ends in `.xlsx`.
3. Choose **Save**.

**Save as** never replaces a file. After the save, the title bar shows the new file, and <kbd>Ctrl+S</kbd> saves there.

- If something would be left out, the dialog lists it with the names of its sheets. Scroll a long list with the mouse or with <kbd>Page Down</kbd> and <kbd>Page Up</kbd>.
- If some formulas could not be recalculated, Jadawel asks you to continue with the saved results. Choose **Use cached results** to go on, or **Cancel**.

Jadawel refuses to save in its own program folder. Choose a folder such as Documents.

## If a save was cut short

If the computer stops in the middle of a save, the file on the disk stays whole. The next time you open it, Jadawel tells you about the other version beside it, once. Click **Open it**, **Delete it** or **Keep it**.

## What a saved file loses

Jadawel starts from the file you opened and changes only what you changed. What it cannot show, such as conditional formatting, comments, data validation, pivot tables, sparklines and page setup, stays in the file.

Some things cannot stay. Jadawel names them before it saves, with their sheets:

- **Macros and digital signatures.** An `.xlsx` file cannot have macros, and a signature is only valid for the original file.
- **What points to cells that moved.** You inserted or deleted rows or columns, sorted, or cut cells and pasted them somewhere else. The saved file then leaves out what Jadawel cannot adjust on that sheet: conditional formatting, data validation, comments, sparklines, page breaks, pivot tables, slicers, protected ranges, form controls and embedded objects. Undo the change and they are kept.
- **What names a sheet that you renamed or deleted,** for example a rule or a pivot table that uses its cells.
- **What Jadawel cannot read in an `.ods` file or a Strict Open XML workbook.** It builds a new workbook from these files.

**Keep the original file** if the list names something you need.

## Export

Export writes a file and leaves the saved state of the workbook as it was.

1. Press <kbd>Ctrl+K</kbd> and run **Export workbook or active sheet**, choose **Export** on the side rail, or choose **File** > **Export workbook or active sheet**.
2. Choose **XLSX**, **CSV** or **TSV**. The path ends in that extension.
3. Choose **Export**.

- **XLSX** writes the whole workbook, with the same limits as a save. See [What a saved file loses](#what-a-saved-file-loses).
- **CSV** and **TSV** write the active sheet only, as text, the way the cells show it. A CSV file separates values with commas. A TSV file separates them with tabs. Formulas, formatting and charts are not in these files. Text that starts with `=`, `+`, `-` or `@` gets a `'` in front of it, so that another program does not run it as a formula.

## Close with unsaved changes

When you close the window with changes that are not saved, Jadawel asks: *Discard unsaved changes?* Choose **Discard changes** to close, or **Cancel** to go back.

## A file does not open

A message box shows **Error opening**, the path of the file and the reason, in English. Jadawel does not open a window. The file may be damaged, too large (more than 64 MB without its pictures), or not a spreadsheet. Open it in the program that made it and save a copy as `.xlsx`. See [Fixing problems](11-fix-problems.md).
