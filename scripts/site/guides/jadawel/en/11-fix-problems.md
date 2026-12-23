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

On Windows, open **Settings** > **Apps** > **Installed apps**, choose Jadawel and uninstall it. Your workbooks are not touched.

The list of recent files stays on your computer. To delete it too, delete the folder `%LOCALAPPDATA%\Jadawel` after you uninstall. On macOS and Linux, if you remove Jadawel with Maktab Setup, **Delete my data** deletes the list.

## The app warns before it opens

On macOS, the system may warn before the first launch. The archive is not signed for macOS.

## A file does not open

A message box shows **Error opening**, the path of the file and the reason, in English. Jadawel does not open a window.

- Check that the file is a `.xlsx`, `.ods`, `.csv` or `.tsv` file.
- A damaged file, or a file larger than 64 MB without its pictures, does not open. Open it in the program that made it and save a new copy.

## A file opens read only

A line at the bottom of the grid says why. See [Open and save](02-open-and-save.md).

## A sheet with Hijri dates does not open in Excel

Excel may refuse a workbook that an older Jadawel saved after the **Hijri date** button was used. Open the workbook in Jadawel, change any cell, and save a new copy. The dates are kept in the copy.

## A cell shows #SPILL!

The formula needs more than one cell, and something is in the way: text, a merged cell, a table or the edge of the sheet. Clear those cells or move the formula. See [Formulas that fill more than one cell](03-enter-and-edit.md#formulas-that-fill-more-than-one-cell).

## Undo does not work

Jadawel keeps up to 128 steps or 16 MiB of history. When the limit is passed, the line *Undo unavailable* appears at the bottom of the grid.

## Something is missing in the saved file

Jadawel does not keep everything of an Excel file. Go back to the original file, and read [What a saved file loses](02-open-and-save.md#what-a-saved-file-loses).

## The sheet is cut off

The line **Incomplete grid · zoom in** means that the grid is too large to draw at this zoom. Choose **Zoom in** in the status bar.

## Nothing helps

When you report a problem, add the version from **About Jadawel**. Jadawel writes a log in the `jadawel-logs` folder inside the temporary folder of your system. The log can hold the names of your files and sheets, but not the folders they are in. Read it before you send it.
