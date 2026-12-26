# Open and save

## Start a new workbook

Press <kbd>Ctrl+N</kbd>, or choose **File** > **New workbook**. A blank workbook opens in a window of its own. In Arabic, its sheet runs from right to left. The workbook you were in stays open as it was.

## Open a file

Press <kbd>Ctrl+O</kbd>, or choose **File** > **Open**, and pick one file or several. You can also double-click a file, or drop it on the Jadawel shortcut. Jadawel reads `.xlsx`, `.xlsm`, `.xltx`, `.xltm`, `.ods`, `.csv` and `.tsv` files.

Each file you open from Jadawel gets a window of its own. A blank workbook you did not use closes.

Opening a file does not change it. It changes only when you save.

## Open a recent file

The **File** menu lists the last ten files you opened or saved under a new name. Click one to open it. The command field (<kbd>Ctrl+K</kbd>) finds them by name or folder too.

- **Keep a file in the list.** Click the pin beside it. Pinned files come first.
- **Take a file off the list.** Go to it with the arrow keys and press <kbd>Delete</kbd>. The file itself stays where it is.
- **Clear the list.** Choose **Clear list**. Pinned files stay.

If a file was moved or deleted, Jadawel says so and offers to remove it from the list. The list holds only the paths of the files, and it stays on your computer. Files in the folder for temporary files, such as an attachment opened from a mail, are not listed.

**Not found** beside a file means that it is no longer at its place, or that its drive is not connected. If a drive is slow to answer, a line at the bottom of the window names the file that is opening, and you can go on working.

## Read only

Some files open for reading only. A line at the bottom of the grid says why:

- **Read only: this workbook is too large to edit in Jadawel.** The workbook has more than 500,000 cells, or it was too large to load in full.
- **Read only: every sheet in this workbook is hidden.**

In a read-only workbook you can look, search and copy cells. You cannot change, save or export it.

## Show a hidden sheet

When a workbook has hidden sheets, the sheets pane lists **Show hidden sheets…**. Choose it, then choose a sheet name to show it. A sheet that is marked very hidden in the file stays hidden. Jadawel tells you: “Very hidden sheets can’t be shown here.”

## Save

Press <kbd>Ctrl+S</kbd>, or click **Save** in the title bar. Jadawel writes to the open Excel file. It writes the new version beside the file, checks it, and only then puts it in place of the old one. The status bar then says **Saved on this device**.

A new workbook, a `.csv` file and a `.tsv` file have no Excel file yet, so Jadawel asks where to save it.

A question opens first in these cases:

- **The file would lose something.** The question lists it, with the names of its sheets. After you replace the file, Jadawel asks again only when a later save would lose something more.
- **Some formulas could not be recalculated.** Their saved results may be out of date.
- **Another program changed the file after you opened it.** Replacing the file discards those changes.

**Save a copy** keeps the file and asks for a new name. **Replace anyway** writes over the file. **Cancel** goes back.

If the file cannot be replaced, a message says why. It can be read-only, open in another program or have more than one name on the disk. Save a copy instead.

### Macros, templates and OpenDocument files

A file with macros (`.xlsm`) keeps them, and a template (`.xltx`, `.xltm`) stays a template. Jadawel cannot save OpenDocument files (`.ods`), so such a file stays as it is and Jadawel offers **Save a copy**.

Cells that use a function from the macros keep their last result. Jadawel cannot calculate them, so it tells you that results may be out of date. Excel calculates them again. If such a function has the name of an Excel function, for example `TextJoin`, the cells still use the one from the macros, also in formulas you type.

## Save as

1. Press <kbd>Ctrl+Shift+S</kbd> or <kbd>F12</kbd>, or choose **File** > **Save as**.
2. The save window of your system opens with a suggested name. Choose the folder, the name and the type: `.xlsx`, `.xlsm` (with macros), `.xltx` (template) or `.xltm` (template with macros).
3. Choose **Save**.

If you choose a file that is already there, the system asks before you replace it. If another program changes that file while Jadawel saves, Jadawel leaves it as it is and tells you. Save again to replace it. Some Linux desktops have no save window. There Jadawel asks for a path, and a path you type never replaces a file. After the save, the title bar shows the new file, and <kbd>Ctrl+S</kbd> saves there.

- If something would be left out, the dialog lists it with the names of its sheets. Scroll a long list with the mouse or with <kbd>Page Down</kbd> and <kbd>Page Up</kbd>.
- If some formulas could not be recalculated, Jadawel asks you to continue with the saved results. Choose **Use cached results** to go on, or **Cancel**.

Jadawel refuses to save in its own program folder. Choose a folder such as Documents.

## If a save was cut short

If the computer stops in the middle of a save, the file on the disk stays whole. The next time you open it, Jadawel tells you about the other version beside it, once. Click **Open it**, **Delete it** or **Keep it**.

## Get unsaved work back

While you work, Jadawel keeps a copy of what is not saved yet. It makes the copy when you pause for a few seconds, and at once when the computer shuts down or restarts, or when you sign out, in case you shut down without an answer to its question. A formula you have not finished, and a field you are typing in for a chart, are in the copy too.

The next time you start Jadawel without a file, or open the same file, it says **Unsaved work was found**, with the name of the file, the age of the copy and the folder of the file.

- **Restore** shows the work again as unsaved changes. Your file stays as it is until you save. If another program changed the file in the meantime, Jadawel asks before it replaces it.
- **Later** keeps the copy. Jadawel asks again the next time.
- **Delete the copy** removes it for good.

If the copy does not have everything that was in the workbook, the question names what is missing. A copy from a newer version of Jadawel stays as it is, and Jadawel tells you to update.

Jadawel deletes the copy when you save, or when you choose **Discard changes**. The copies are on your computer only, in the `recovery` folder inside the [Jadawel data folder](11-fix-problems.md). On Linux that is `~/.local/state/Jadawel`. They do not replace saving: work from the last few seconds before a power cut can be missing, and so can text that a field does not accept.

## What a saved file loses

Jadawel starts from the file you opened and changes only what you changed. What it cannot show, such as comments, pivot tables, sparklines and page setup, stays in the file. [Conditional formatting](06-sort-filter-and-charts.md#colors-bars-and-icons-from-rules) and [data validation](03-enter-and-edit.md#rules-for-what-may-be-typed) work here and stay in the file too. When you insert, delete, sort or move cells, or rename a sheet, these follow their cells.

Some things cannot stay. Jadawel names them before it saves, with their sheets:

- **Macros,** if you save as `.xlsx` or `.xltx`. Keep the extension `.xlsm` or `.xltm` and the macros stay as they are. Jadawel never runs or changes them. If you renamed or deleted a sheet, Jadawel reminds you that macros may still look for it. Jadawel does not check cell addresses inside macros.
- **The digital signature.** It is valid only for the original file. A signature on the macros themselves stays with them.
- **What has no right place any more.** You inserted a row in the middle of a pivot table, sorted some of the rows that a rule is for, or deleted cells that a rule uses. If you move cells at all, the saved file also leaves out saved views, form controls and embedded objects on that sheet. Undo the change and they are kept.
- **What uses a sheet that you deleted,** for example a rule or a pivot table that uses its cells.
- **What Jadawel cannot read** in an `.ods` file or a Strict Open XML workbook. It builds a new workbook from these files.

**Keep the original file** if the list names something you need.

## Export

Export writes a file and leaves the saved state of the workbook as it was.

1. Press <kbd>Ctrl+K</kbd> and run **Export workbook or active sheet**, choose **Export** on the side rail, or choose **File** > **Export workbook or active sheet**.
2. The save window of your system opens. Choose the folder, the name and the type.
3. Choose **Save**. You cannot export over the file that is open in the window. A file that another program changes meanwhile is not replaced, as with **Save as**.

- **Excel** files (`.xlsx`, `.xlsm`, `.xltx`, `.xltm`) hold the whole workbook, with the same limits as a save. See [What a saved file loses](02-open-and-save.md#what-a-saved-file-loses).
- **CSV** and **TSV** write the active sheet only, as text, the way the cells show it. A CSV file separates values with commas. A TSV file separates them with tabs. Formulas, formatting and charts are not in these files. Text that starts with `=`, `+`, `-` or `@` gets a `'` in front of it, so that another program does not run it as a formula.

## Print or save as PDF

1. Press <kbd>Ctrl+P</kbd>, click **Print** on the side rail, or press <kbd>Ctrl+K</kbd> and run **Print or save as PDF…**.
2. Look at the pages. They are the pages that will come out.
3. Choose what to print: this sheet, the print area, the selection or every sheet. Each [selected area](03-enter-and-edit.md#select-several-areas) starts a new page.
4. Choose the paper and the scale. **Fit to width** puts all columns on one page. **Repeat headings** prints the heading rows on every page. **Gridlines** prints the lines between the cells.
5. Click **Print**, or click **Save as PDF** and choose a name.

If something will not look right on paper, a line above the pages says so: results that may be out of date, numbers that do not fit their column, headers and footers in the file, a print area made by a formula, or cells to print that are all hidden. A result that may be out of date has a small orange corner on paper too.

The PDF keeps the text, so you can search and copy it, in Arabic too. A right-to-left sheet starts on the right.

Limits of printing:

- Hidden sheets, rows and columns are not printed.
- Headers and footers of the workbook are not printed yet. Shapes and text boxes are not printed.
- On Windows, each page goes to the printer as a picture of up to 600 dots per inch. A PDF you save keeps the text as text.
- On macOS and Linux, a print job uses one paper size: that of the first page, or the usual paper of the printer if it does not have that size. A larger page becomes smaller to fit.
- The PDF has no accessibility tags. A screen reader can read its words, but does not learn the row and the column of a cell.

To always print the same cells, select them and run **Set print area** from the command field. **Clear print area** removes it. Jadawel follows the page setup, the print area and the page breaks of an `.xlsx` file, and keeps them in the copy you save.

## Close with unsaved changes

When you close the window with changes that are not saved, Jadawel asks whether to save them first.

- **Save** saves the workbook, and then closes the window. A workbook without a file gets a name first, and you see what the file would lose, as with **Ctrl+S**. If you cancel the save, or it fails, the window stays open with your changes.
- **Keep editing**, <kbd>Esc</kbd> or a click beside the question goes back to the workbook.
- **Discard changes** closes the window without saving.

What you changed in an open box or in a form beside the sheet, such as a formatting rule, goes into the workbook first, so the question counts it and says so. The same is true for a font or a size you typed without <kbd>Enter</kbd>, and for a chart series you did not add yet. If it cannot be used, the window stays open and says why. It also stays when you changed more than one part of a column filter, because a column uses only one.

On a Mac, **Quit Jadawel** (<kbd>Cmd</kbd>+<kbd>Q</kbd>) and **Quit** in the Dock ask the same question.

When the computer shuts down or restarts, or when you sign out, Jadawel asks about unsaved changes as it does when you close it, on Windows and on a Mac. An installer that closes open apps on Windows waits for the same question. A print job or a save that is still running holds up the shutdown too. Otherwise nothing is held up.

- On Windows, the shutdown screen says that Jadawel has unsaved changes. Choose Cancel there to get to the question. If you choose “Shut down anyway” instead, Jadawel closes without an answer and offers a copy of your work the next time.
- A Mac stops the shutdown. Answer the question, then shut down again.

On Linux there is no question at a shutdown, only the copy of your work that comes back the next time.

## A file does not open

A message box shows **Error opening**, the path of the file and the reason, in English. Jadawel does not open a window. The file may be damaged, too large (more than 64 MB without its pictures), or not a spreadsheet. Open it in the program that made it and save a copy as `.xlsx`. See [Fixing problems](11-fix-problems.md).
