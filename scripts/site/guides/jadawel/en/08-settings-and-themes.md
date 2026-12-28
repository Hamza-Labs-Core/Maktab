# Settings, panes and zoom

Language, theme and dark page are in Settings. They are one choice for all Maktab apps that use the shared Settings: change them in one app, and the others follow within a moment, also those that are open.

## Open Settings

- Click **Settings** in the title bar, or press <kbd>Ctrl+,</kbd>.
- Or press <kbd>Ctrl+Shift+K</kbd>, type **Settings** and press <kbd>Enter</kbd>.

A choice applies at once. You do not have to save it.

## Language

Choose Arabic, English or **Same as system**, the language of your computer. Until you choose, Jadawel follows the system.

The language changes the window only. The direction of a sheet does not change. To change it, see [Sheets, rows and columns](05-sheets-rows-and-columns.md).

To use another language for one time only, add `--rtl` for Arabic or `--ltr` for English when you start Jadawel from a terminal.

## Light and dark theme

Choose light, dark or **Same as system**. Until you choose, Jadawel follows the system.

The command field also has **Switch dark / light appearance** and **Switch to Arabic**, or **Switch to English** in the Arabic window. To use the dark theme for one time only, start Jadawel with `--dark`.

## Dark page

In the dark theme, the grid opens on a dark page.

- For a white page, choose **White page** on the toolbar or press <kbd>Ctrl+Shift+9</kbd>. **Dark page** brings the dark one back.
- To choose the shade, open Settings. The shades are **Graphite**, **Slate** and **Warm charcoal**.

The colors you gave your cells stay in the file. Saved and exported files do not change with the theme or the page.

## Show or hide the panes

- **Sheets**, on the side rail, shows or hides the sheets pane.
- **Inspector**, on the side rail, shows or hides the format pane.
- **Focus grid** closes both panes, or opens both again.

The commands **Show or hide the sheets pane** and **Show or hide the format pane** do the same from the command field.

## Zoom

- Choose **Zoom in** or **Zoom out** in the status bar. Each step is 10%. Zoom runs from 50% to 200%.
- Hold <kbd>Ctrl</kbd> and turn the mouse wheel.
- Click the percentage to return to 100%.

## Run a command by name

Press <kbd>Ctrl+Shift+K</kbd>. The command field lists the commands, with a shortcut where there is one, such as **Sort and filter** <kbd>Ctrl+Shift+L</kbd>. You can type the name in Arabic or English.

## Update Jadawel

- Jadawel looks for a new version by itself. When one is ready, a bar under the title bar offers **Update now**.
- To look yourself, run **Check for updates** from the command field, or choose **File** > **About Jadawel** and then **Check for updates**.
- Nothing is installed until you choose **Update now**.
- If a workbook has changes that are not saved, Jadawel asks whether to save them before updating. Choose **Save** or **Discard changes**. **Save** works like <kbd>Ctrl+S</kbd>, and a workbook without a file gets a name first. **Cancel update** stops the update, and every window stays open. The update also stops if what you are typing cannot be saved yet, such as an unfinished formula, and Jadawel says why.
- After the update, every workbook you had open comes back, on the same sheet and at the same place. This needs a saved file. A new workbook you never saved does not come back.
- While Jadawel waits for its other windows, you can still stop the update with **Cancel the update** in the bar.

## About Jadawel

Choose **File** > **About Jadawel**, or run **About Jadawel** from the command field. The window shows the version, the license and **Check for updates**. Choose **Close**.

## Reopen an Excel sheet

Jadawel opens the sheet at its saved zoom (50% to 200%) and position. On a right-to-left sheet, columns count from the right. Use the arrow keys to move from the active cell. The sheet list shows the tab color beside the sheet name.

Saving an XLSX file keeps Excel’s zoom, selection, split panes, page view, hidden headings and zeros. Jadawel shows one grid. Freezing rows or columns replaces the split. Row and column groups keep their levels, closed groups and summary positions. Widths, formats and hidden columns can extend to the last column, XFD.
