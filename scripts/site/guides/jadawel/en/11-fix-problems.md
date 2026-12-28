# Fixing problems

## Update Jadawel

Jadawel looks for updates by itself. When one is ready, a bar under the title bar offers **Update now**.

- To look for an update yourself, run **Check for updates** from the command field, or choose **File** > **About Jadawel** > **Check for updates**.
- The bar says **You have the latest version.** when there is nothing new.
- Nothing is installed until you choose **Update now**.
- If you have changes that are not saved, Jadawel asks whether to save them first. See [Open and save](02-open-and-save.md).
- After the update, your saved workbooks open again at the same place. If a file was moved or deleted in the meantime, Jadawel tells you which one it could not open.

If the update fails, the bar says **Update failed.** Choose **Try again**.

## Remove Jadawel

On Windows, open **Settings** > **Apps** > **Installed apps**, choose Jadawel and uninstall it. On macOS and Linux, you can remove it with Maktab Setup. Your workbooks are not touched.

The list of recent files, the logs and the copies of unsaved work stay on your computer. To delete them too, tick **Delete my data** in the window that opens when you uninstall. It is off at first. It deletes the whole Jadawel data folder and everything in it, with the copies, and you cannot undo that. The folder is:

- Windows: `%LOCALAPPDATA%\Jadawel`
- macOS: `~/Library/Application Support/Jadawel`
- Linux: `~/.local/share/Jadawel`, and `~/.local/state/Jadawel` for the copies of unsaved work

Language, theme and dark page are not in that folder. They stay, because they belong to all Maktab apps that use the shared Settings.

## The app warns before it opens

On macOS, the system may warn before the first launch. The archive is not signed for macOS.

## A file does not open

A message box shows **Error opening**, the path of the file and the reason, in English. Jadawel does not open a window.

- Check that the file is a `.xls`, `.xlsb`, `.xlsx`, `.ods`, `.csv` or `.tsv` file.
- A damaged file, or a file larger than 64 MB without its pictures, does not open. Open it in the program that made it and save a new copy.

## A file opens read only

A line at the bottom of the grid says why. See [Open and save](02-open-and-save.md).

## A sheet with Hijri dates does not open in Excel

Excel may refuse a workbook that an older Jadawel saved after the **Hijri date** button was used. Open the workbook in Jadawel, change any cell, and save a new copy. The dates are kept in the copy.

## A cell shows #SPILL!

The formula needs more than one cell, and something is in the way: text, a merged cell, a table or the edge of the sheet. Clear those cells or move the formula. See [Formulas that fill more than one cell](03-enter-and-edit.md#formulas-that-fill-more-than-one-cell).

## Undo does not work

Jadawel keeps up to 128 steps or 16 MiB of history. When the limit is passed, the line “Undo unavailable” appears at the bottom of the grid.

## Something is missing in the saved file

Jadawel does not keep everything of an Excel file. Go back to the original file, and read [What a saved file loses](02-open-and-save.md#what-a-saved-file-loses).

## The sheet is cut off

The line **Incomplete grid · zoom in** means that the grid is too large to draw at this zoom. Choose **Zoom in** in the status bar.

## Nothing helps

When you report a problem, add the version from **About Jadawel**. Jadawel writes a log for each day in the `logs` folder inside its data folder, and each time it starts it removes all but the last 14. The place of the data folder is under **Remove Jadawel** on this page. The log can hold the names of your files and sheets, but not the folders they are in. Read it before you send it.

## Check accessibility

Press <kbd>Ctrl+Shift+K</kbd>, search for **Check accessibility** and press <kbd>Enter</kbd>. The list opens beside the sheet. Use ↑ and ↓ to visit each finding. The screen reader announces its position, sheet, cell and problem. For a hidden sheet, unhide it to see the location.

Press <kbd>Enter</kbd> to reach the suggested fix. Type a meaningful sheet name or a description for a floating picture or chart, then press <kbd>Enter</kbd>. For example, describe the trend in a chart, such as “Sales doubled in March”. Save as XLSX to keep descriptions in Excel.

For other findings, activate the button to unmerge cells in a table, switch text to black or white against its fill, or set a sheet with Arabic text to right-to-left. Review mixed-language sheets before changing direction. Press <kbd>Esc</kbd> to return to the grid. Undo and redo work for each fix.
