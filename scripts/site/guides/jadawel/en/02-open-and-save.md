# Open and save

## Start a new workbook

Press <kbd>Ctrl+N</kbd>, or choose **File** > **New workbook**. A blank workbook opens in a window of its own. In Arabic, its sheet runs from right to left. The workbook you were in stays open as it was.

## Start from a template

Choose **File** > **New from Template** or press <kbd>Ctrl+Shift+N</kbd>. You can also find the command with <kbd>Ctrl+Shift+K</kbd>. The gallery starts in the window language. To switch between English and Arabic, press <kbd>Shift+Tab</kbd> from the first template and then <kbd>Enter</kbd>.

Use the up and down arrows to choose Monthly Budget, Invoice, Project Tracker, Expense Report or Inventory. Press <kbd>Enter</kbd> to open a separate workbook or <kbd>Esc</kbd> to go back. Arabic sheets run from right to left and show amounts in Saudi riyals. English sheets run from left to right and use dollars.

Replace the examples in column A and enter numbers in columns B and C on rows 4 through 15. Formulas calculate each result in column D and the totals in row 16. Project Tracker also shows each task's status in column E. Press <kbd>Ctrl+S</kbd> to give the file a name.

## Open a file

Press <kbd>Ctrl+O</kbd>, or choose **File** > **Open**, and pick one file or several. You can also double-click a file, or drop it on the Jadawel shortcut. Jadawel reads `.xls`, `.xlsb`, `.xlsx`, `.xlsm`, `.xltx`, `.xltm`, `.ods`, `.csv` and `.tsv` files.

For an older Excel file (`.xls`) or a binary workbook (`.xlsb`), press <kbd>Ctrl+S</kbd> and choose **Save a copy**. Pick a new `.xlsx` name. The original stays unchanged. Check the copy before sharing it. Unsupported formulas keep only their saved results, and macros do not carry over.

Each file you open from Jadawel gets a window of its own. A blank workbook you did not use closes.

Opening a file does not change it. It changes only when you save.

## Import text

Choose **File** > **Open** and select a CSV, TSV, TAB or TXT file. Check the first eight rows in **Import text**. To try other settings later, open the original file again. Direct desktop and command-line opens keep their automatic settings.

Set **Start row** to the first line of the table. For example, enter 4 to skip three lines of bank details. Check the detected separator or choose a comma, semicolon, tab, pipe, space or one custom character. If Arabic looks wrong, try **Windows-1256 Arabic** or **ISO-8859-6 Arabic**. You can also choose UTF-8, UTF-16 in either byte order, Windows-1252 or Latin-1.

Choose the number sample that matches the decimal and thousands signs. Jadawel also reads `١٬٢٣٤٫٥` and `۱۲۳۴٫۵`. Use **Next columns** to reach later fields.

- **General** recognizes numbers and true or false values.
- **Text** keeps `00123`, long account numbers and the original digits exactly as entered.
- **Date** reads day first (DMY), month first (MDY) or year first (YMD). Invalid dates stay as text.
- **Skip** dims the column and leaves it out of the sheet.

Use <kbd>Tab</kbd> and <kbd>Shift+Tab</kbd> to move between controls. Choose **Import** or press <kbd>Esc</kbd> to cancel.

## Open a recent file

The **File** menu lists the last ten files you opened or saved under a new name. Click one to open it. The command field (<kbd>Ctrl+Shift+K</kbd>) finds them by name or folder too.

- **Keep a file in the list.** Click the pin beside it. Pinned files come first.
- **Take a file off the list.** Go to it with the arrow keys and press <kbd>Delete</kbd>. The file itself stays where it is.
- **Clear the list.** Choose **Clear list**. Pinned files stay.

If a file was moved or deleted, Jadawel says so and offers to remove it from the list. The list holds only the paths of the files, and it stays on your computer. Files in the folder for temporary files, such as an attachment opened from a mail, are not listed.

**Not found** beside a file means that it is no longer at its place, or that its drive is not connected. If a drive is slow to answer, a line at the bottom of the window names the file that is opening, and you can go on working.

## Read only

Some files open for reading only. A line at the bottom of the grid says why:

- **Read only: this workbook is too large to edit in Jadawel.** The workbook has more than 4,000,000 cells, or it was too large to load in full.
- **Read only: every sheet in this workbook is hidden.**

In a read-only workbook you can look, search and copy cells. You cannot change, save or export it.

## Show a hidden sheet

When a workbook has hidden sheets, the sheets pane lists **Show hidden sheets…**. Choose it, then choose a sheet name to show it. A sheet that is marked very hidden in the file stays hidden. Jadawel tells you: “Very hidden sheets can’t be shown here.”

## Save

Press <kbd>Ctrl+S</kbd>, or click **Save** in the title bar. Jadawel writes to the open Excel or OpenDocument file. It writes the new version beside the file, checks it, and only then puts it in place of the old one. The status bar then says **Saved on this device**.

For a new workbook or an imported CSV or TSV file, Jadawel asks where to save the workbook.

A question opens first in these cases:

- **The file would lose something.** The question lists it, with the names of its sheets. After you replace the file, Jadawel asks again only when a later save would lose something more.
- **Some formulas could not be recalculated.** Their saved results may be out of date.
- **Another program changed the file after you opened it.** Replacing the file discards those changes.

**Save a copy** keeps the file and asks for a new name. **Replace anyway** writes over the file. **Cancel** goes back.

If the file cannot be replaced, a message says why. It can be read-only, open in another program or have more than one name on the disk. Save a copy instead.

### Macros, templates and OpenDocument files

A file with macros (`.xlsm`) keeps them, and a template (`.xltx`, `.xltm`) stays a template. Jadawel saves OpenDocument files (`.ods`), keeping the sheet direction, values, dates, cell links, notes, names, OpenFormula formulas, merged cells, row and column sizes, validation rules, sparklines, sheet protection with what it allows, and common formatting. Extra files in the package stay intact. Underlines, special number formats, dates that are not written like 2026-12-30, whatever is hidden under merged cells, page setup, print areas, repeating print titles, charts, tables, filters, pivot tables, passwords of Excel sheets, threaded replies and Excel features such as macros can be lost. Saving an OpenDocument file as Excel keeps the protection of a sheet, but not its password. The warning names what this file would lose. Review it before replacing the original.

Edit the numbers and save as `.xlsm` to keep the macros, buttons, ActiveX controls, embedded objects, sheet backgrounds and custom XML. Jadawel never runs macros or activates objects. When a preview is available, use **Next picture** in the command field to move to it and hear its description. If you choose `.xlsx`, Jadawel warns you before removing macros from the saved copy.

Cells that use a function from the macros keep their last result. Jadawel cannot calculate them, so it tells you that results may be out of date. Excel calculates them again. If such a function has the name of an Excel function, for example `TextJoin`, the cells still use the one from the macros, also in formulas you type.

## Save as

1. Press <kbd>Ctrl+Shift+S</kbd> or <kbd>F12</kbd>, or choose **File** > **Save as**.
2. The save window of your system opens with a suggested name. Choose the folder, the name and the type: **OpenDocument Spreadsheet** (`.ods`), `.xlsx`, `.xlsm` (with macros), `.xltx` (template) or `.xltm` (template with macros).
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

## Pivot tables, slicers and timelines

Use the arrow keys to enter a pivot table. The status bar and screen reader give its range and say it is read only. You can edit the rest of the report. If the pivot table reads cells of the same workbook, you can [change its layout and values](06-sort-filter-and-charts.md#values-and-calculated-fields), [filter it with slicers and timelines](06-sort-filter-and-charts.md#slicers) and refresh it here. For other sources, edit the source data, save the workbook and refresh the pivot table in Excel.

When you save in Excel format, Jadawel keeps the pivot table, its saved data, slicers, timelines and sheet direction. An ODS copy keeps the displayed results and sheet direction but loses the interactive pivot table, slicers and timelines. Jadawel says so before it saves. Insert or delete whole rows above the table or columns before it to move it. On a right-to-left sheet, earlier columns are on the right. If a change splits the table, undo it before saving.

## What a saved file loses

Point at a cell to read its note or discussion. You can also select the cell with the arrow keys. The text appears below the grid and is available to screen readers. For a long discussion, scroll there or use <kbd>Alt+Page Down</kbd> and <kbd>Alt+Page Up</kbd>. Arabic notes read from right to left.

When you save as XLSX, the file keeps authors, times, replies and whether a discussion is resolved. Notes and replies follow their cells when you sort rows or insert or delete rows or columns. Deleting the cell itself removes its discussion.

Jadawel starts from the file you opened and changes only what you changed. What it cannot show, such as pivot tables, stays in the file. [Conditional formatting](06-sort-filter-and-charts.md#colors-bars-and-icons-from-rules) and [data validation](03-enter-and-edit.md#rules-for-what-may-be-typed) work here and stay in the file too. When you insert, delete, sort or move cells, or rename a sheet, these follow their cells.

Some things cannot stay. Jadawel names them before it saves, with their sheets:

- **Macros,** if you save as `.xlsx` or `.xltx`. Keep the extension `.xlsm` or `.xltm` and the macros stay as they are. Jadawel never runs or changes them. If you renamed or deleted a sheet, Jadawel reminds you that macros may still look for it. Jadawel does not check cell addresses inside macros.
- **The digital signature.** It is valid only for the original file. A signature on the macros themselves stays with them.
- **What has no right place any more.** You inserted a row in the middle of a pivot table, sorted some of the rows that a rule is for, or deleted cells that a rule uses. If you move cells at all, the saved file also leaves out form controls, embedded objects and views with settings that Jadawel cannot read on that sheet. Undo the change and they are kept.
- **What uses a sheet that you deleted,** for example a rule or a pivot table that uses its cells.
- **What Jadawel cannot read** in an `.ods` file or a Strict Open XML workbook. It builds a new workbook from these files.

**Keep the original file** if the list names something you need.

## Export

Export writes a file and leaves the saved state of the workbook as it was.

1. Press <kbd>Ctrl+Shift+K</kbd> and run **Export workbook or active sheet**, choose **Export** on the side rail, or choose **File** > **Export workbook or active sheet**.
2. The save window of your system opens. Choose the folder, the name and the type.
3. Choose **Save**. You cannot export over the file that is open in the window. A file that another program changes meanwhile is not replaced, as with **Save as**.

- **Excel** files (`.xlsx`, `.xlsm`, `.xltx`, `.xltm`) hold the whole workbook, with the same limits as a save. See [What a saved file loses](02-open-and-save.md#what-a-saved-file-loses).
- **CSV** and **TSV** write the active sheet only, as text, the way the cells show it. By default a CSV file separates values with commas. A TSV file separates them with tabs. Formulas, formatting and charts are not in these files. Text that starts with `=`, `+`, `-` or `@` gets a `'` in front of it, so that another program does not run it as a formula.

In the File menu, turn on **Decimal comma in CSV and TSV** for files such as `1.234,50;12,5%`. CSV then uses semicolons between columns and TSV still uses tabs. Use the grouping sign set on your computer. The check mark applies to files you open or export from this window. Changing it leaves the current sheet alone. Turn it off before opening a comma-separated CSV. Files opened directly from the desktop use the default settings.

When exporting CSV or TSV, choose the separator and encoding after choosing the destination. Use **UTF-8 BOM** for Excel, UTF-8 without a marker, UTF-16LE or Windows-1256. If a character cannot be written in Windows-1256, export again with UTF-8. For custom separators, select the same character when reopening. Text files do not store column types. Choose **Text** again for identifiers, or save as XLSX to keep every type.

## Print or save as PDF

1. Press <kbd>Ctrl+P</kbd>, click **Print** on the side rail, or press <kbd>Ctrl+Shift+K</kbd> and run **Print or save as PDF…**.
2. Look at the pages. They are the pages that will come out.
3. Choose what to print: this sheet, the print area, the selection or every sheet. Each [selected area](03-enter-and-edit.md#select-several-areas) starts a new page.
4. Choose the paper and the scale. **Fit to width** puts all columns on one page. **Repeat headings** prints the heading rows on every page. **Gridlines** prints the lines between the cells.
5. Click **Print**, or click **Save as PDF** and choose a name.

If the file has **Headers and footers**, they appear in the preview, on paper and in the PDF. Clear **Headers and footers** to leave them out for this job. The file keeps its settings. Check the preview before sharing a PDF, since a field can show the folder path as well as the file name. The first page and even pages can have their own text and pictures. A header or footer can show a logo, the page number and total page count, the date and time, and the sheet name.

If something will not look right on paper, a line above the pages says so: results that may be out of date, numbers that do not fit their column, a picture that could not be printed, a print area made by a formula, or cells to print that are all hidden. A result that may be out of date has a small orange corner on paper too.

The PDF keeps the text, so you can search and copy it, in Arabic too. A right-to-left sheet starts on the right.

Limits of printing:

- Hidden sheets, rows and columns are not printed.
- On Windows, each page goes to the printer as a picture of up to 600 dots per inch. A PDF you save keeps the text as text.
- On macOS and Linux, a print job uses one paper size: that of the first page, or the usual paper of the printer if it does not have that size. A larger page becomes smaller to fit.
- The PDF has no accessibility tags. A screen reader can read its words, but does not learn the row and the column of a cell.

To always print the same cells, select them and run **Set print area** from the command field. **Clear print area** removes it. Jadawel follows the page setup, the print area and the page breaks of an `.xlsx` file, and keeps them in the copy you save.

When you save an `.xlsx` file, Jadawel keeps the paper size, orientation, margins, scaling, centring, gridlines and headings, along with the rows and columns repeated on each page. It also keeps separate headers and footers for the first, odd and even pages. A manual page break moves with the row or column that starts the next page. Deleting that row or column removes the break.

## Page setup

Press <kbd>Ctrl+Shift+K</kbd> and run **Page setup…**. Use <kbd>Tab</kbd> and <kbd>Shift+Tab</kbd> to move between controls. Press <kbd>Space</kbd> to choose a button or toggle a box. **Apply** saves the choices for this sheet. <kbd>Esc</kbd> cancels them. Preview with <kbd>Ctrl+P</kbd>.

- **Page** sets paper size, orientation and page order. In a right-to-left sheet the first columns print on the right. Choose a percentage of normal size or fit to a number of pages wide and tall. For one page across and as many down as needed, enter 1 and 0.
- **Margins** sets all six distances in inches. Header and footer distances start at the paper edges. You can center the cells horizontally, vertically or both.
- **Sheet** lets you use the current selection, type ranges such as A1:D30,F1:G8 or clear the print area. Enter 1:2 for repeated rows and A:B for repeated columns. Clear either field to stop repeating it. You can print gridlines and row and column headings separately.
- To start a new page before row 20 or column D, select D20 before opening **Page setup…**. On **Sheet**, check the corresponding break. Uncheck it at the same cell to remove it. Fit to pages can override manual breaks.
- In **Headers & footers**, type in the left, center or right section. Choose different first or even pages and edit their sections separately. The first page takes precedence. Choose **PNG** beside a section to insert a picture up to 4 MiB and 16 million pixels.

Use &P for the page number, &N for the page count, &D for the date, &T for the time, &F for the file name and &A for the sheet name. For example, Page &P of &N updates as you print. Use && for a literal ampersand. Remove &G to hide a picture in that section. **Page digits ٠١٢٣٤٥٦٧٨٩** changes page numbers and totals in Jadawel previews and PDFs. Excel uses its own number display settings.

## Close with unsaved changes

When you close the window with changes that are not saved, Jadawel asks whether to save them first.

- **Save** saves the workbook, and then closes the window. A workbook without a file gets a name first, and you see what the file would lose, as with <kbd>Ctrl+S</kbd>. If you cancel the save, or it fails, the window stays open with your changes.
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

## Passwords for Excel files

Choose **File → Save with password** or press <kbd>Shift+F12</kbd>. Enter a new password, press <kbd>Enter</kbd>, then choose a new Excel file. Keep the password somewhere safe. Jadawel cannot recover it.

Applying the password turns off automatic recovery and protects subsequent Excel saves in this window, even if you cancel the file picker. The original file remains unchanged until you replace it. Save frequently with <kbd>Ctrl+S</kbd>. While protection is on, choose an Excel format. Saving as ODS and exporting to CSV or TSV are unavailable.

Open a protected workbook as usual. Type the password and press <kbd>Enter</kbd>. If it is incorrect, try again or press <kbd>Esc</kbd> to cancel. Jadawel opens Standard and Agile files and saves with Agile encryption.
