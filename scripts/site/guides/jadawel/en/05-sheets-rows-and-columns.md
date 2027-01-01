# Sheets, rows and columns

## Sheets

Open the sheets pane with **Sheets** on the side rail. The pane has two tabs: **Sheets** and **Structure**.

### Switch sheets

Choose a sheet in the list. Or press <kbd>Ctrl+PageUp</kbd> for the sheet before, and <kbd>Ctrl+PageDown</kbd> for the sheet after.

### Add a sheet

Choose **+ Add sheet** at the bottom of the pane. The new sheet gets the next free name, and it opens.

### Rename a sheet

1. Choose **Rename sheet** at the bottom of the sheets pane.
2. Type the new name.
3. Choose **Apply**.

A sheet name has 1 to 31 characters. It must differ from the other names, and it cannot start or end with an apostrophe or contain `\ / ? * [ ] :`.

### Duplicate a sheet

Choose **Duplicate sheet** at the bottom of the pane. The copy comes right after the sheet, and it opens. It has the cells, formulas, formatting, charts and pictures of the sheet, with its own tables, names and print area. Conditional formatting and data validation rules come along too. So January becomes February: duplicate it, rename the copy and type the new numbers.

The copy does not get:

- threaded comments and notes that share a drawing with controls. Ordinary notes get independent copies.
- pivot tables, slicers and timelines. The numbers of a pivot table stay as plain numbers.
- buttons and other form controls, and files or objects from other programs
- data connections. The numbers stay.
- pictures in headers and footers

If something is missing, Jadawel tells you right after it makes the copy. The original sheet does not change.

A sheet with some kinds of styled charts or diagrams cannot be duplicated, and neither can one with a table that Jadawel cannot read. Jadawel says so and changes nothing.

### Type on several sheets

On January, press <kbd>Ctrl+Shift+K</kbd> and choose **Toggle sheet for group typing**. Open February and repeat. A check mark identifies each selected sheet. The status bar and screen reader tell you when typing affects more than one sheet.

Type a value or formula on a selected sheet and press <kbd>Enter</kbd>. The same address changes on every selected sheet. On an unselected sheet you type there alone. Choose **Ungroup sheets** to finish. Undo reverses the whole entry together and clears the group.

### Copy or move to another workbook

1. Press <kbd>Ctrl+Shift+K</kbd> and choose **Copy sheet to another workbook**. This replaces the system clipboard with a single-sheet workbook.
2. Switch to the other Jadawel window and run **Paste sheet**. Check formulas that refer to other sheets. Those sheets stay in the source workbook.
3. To move the sheet, delete the original after checking the pasted copy. **Cut sheet to another workbook** also lets you confirm deletion immediately after copying. Paste before replacing the clipboard. Undo works separately in each window.

Transfer is for standalone sheets. Sheets with notes, conditional formatting, unsupported drawings or external workbook links cannot transfer. Both files must use the same date system. Use **Duplicate sheet** within a workbook to keep ordinary notes and conditional formatting.

### Move a sheet

- Drag the sheet up or down in the list. A line shows where it goes. In a long list, hold it at the top or bottom edge to scroll. Press <kbd>Esc</kbd> to cancel.
- Or open the sheet and choose **Move sheet up** or **Move sheet down**.

A formula such as `=SUM(Jan:Mar!B2)` [adds up the sheets](03-enter-and-edit.md#add-up-several-sheets) from `Jan` to `Mar` in the order of the list. When you move one of them out, its number is no longer in the sum. When you move `Jan` below `Mar`, the sum begins with the next sheet.

### Hide and show a sheet

- **Hide sheet** hides the open sheet. Formulas still use its cells. One sheet must stay visible.
- To bring one back, choose **Show hidden sheets…** below the list, and then the sheet.

### Color a sheet

Choose **Sheet color**, pick a color and choose **Apply**. The list shows it beside the name, and Excel shows it on the tab of the sheet. **No color** takes it away.

### Delete a sheet

1. Choose **Delete sheet**.
2. The **Delete sheet?** dialog shows the name. Choose **Delete sheet** to confirm, or **Cancel**.

One sheet must stay visible. Jadawel does not delete the last visible sheet.

### Sheet direction

- Choose the sheet direction button on the toolbar. Its tooltip shows the current direction: **Sheet direction: left to right** or **Sheet direction: right to left**.
- In the inspector, under **Sheet**, choose **Sheet left to right** or **Sheet right to left**.

The direction changes the sheet only. The language of the window does not change. See [Settings, panes and zoom](08-settings-and-themes.md).

## Rows and columns

Open the **Structure** tab in the sheets pane. **Insert row**, **Insert column** and **Merge cells** are on the toolbar too. All of these commands are in the command field.

### Select whole rows and columns

Choose the header of a column or row, such as **B** or **4**. Drag over the headers, or hold <kbd>Shift</kbd> and choose another one, to select several. Hold <kbd>Ctrl</kbd> for headers that are not next to each other. Choose the corner where the headers meet to select the whole sheet.

With the keyboard, <kbd>Ctrl+Space</kbd> selects the column and <kbd>Shift+Space</kbd> the row.

### Insert and delete

When whole rows or columns are selected, these commands add or remove as many as are selected. Otherwise they work on one row or column.

- **Insert row** adds a row above the selected cell.
- **Delete row** removes the row of the selected cell, with everything in it.
- **Insert column** adds a column before the selected cell.
- **Delete column** removes the column of the selected cell, with everything in it.
- **Clear contents** empties the selected cells and keeps their formatting.

Formulas follow the cells they point at when rows or columns move. A formula that pointed at a deleted cell shows `#REF!`.

### Width and height

- Drag the edge of a header to change the size. The size is shown while you drag. Press <kbd>Esc</kbd> to stop without a change.
- Double-click the edge to fit the size to the content.
- To type a size, choose **Column width** or **Row height** in **Structure**. The width is counted in characters and the height in points, as in Excel.
- Select several columns or rows first to change all of them at once.

### Numbers in a narrow column

A part of a number looks like another number, so Jadawel never shows only a part of one:

- A number without a format is rounded to the width of its column. The cell keeps the whole number.
- A number that is a little too wide is drawn slightly smaller.
- Any other number, date or time that does not fit shows `####`. Select the cell to read its value below the grid, or rest the mouse on it.

To see the number again, double-click the edge of the column header, or use **Best fit columns** in **Structure**. In a merged cell, make one of its columns wider.

A long text runs on over empty cells beside it. A number does not.

### Hide and show

1. Select cells in the columns or rows.
2. Choose **Hide columns** or **Hide rows** in **Structure**, or press <kbd>Ctrl+0</kbd> or <kbd>Ctrl+9</kbd>.
3. To bring them back, select the cells on both sides of them and choose **Unhide columns** or **Unhide rows**. Both are in the menu of the headers and in the command field too.

At least one row and one column stay visible.

### The menu of a header

Right-click a header for all of these commands. With the keyboard, select a whole column or row and press the menu key or <kbd>Shift+F10</kbd>.

When a filter is on, these commands leave the rows that it hides as they are.

## Merge cells

1. Select two cells or more.
2. Choose **Merge cells** on the toolbar or in **Structure**.
3. To take the merge away, select the merged cell and choose **Unmerge**.

Only the content of the first cell is shown. What the other cells hold is hidden, not deleted, and it shows again when you unmerge.

The button on the toolbar shows **Merge cells** or **Unmerge**, depending on the selected cell.

## Freeze panes

1. Select the cell below the rows and after the columns that must stay in place.
2. In the inspector, under **Sheet**, choose **Freeze panes**.

The rows above and the columns before the cell stay visible while you scroll. At `A1`, Jadawel freezes the first row and the first column. Choose **Unfreeze panes** to remove the freeze.

You can also run **Freeze or unfreeze panes** from the command field.

## Change the sheet view

Press <kbd>Ctrl+Shift+K</kbd>, type a command name and press <kbd>Enter</kbd>. **Gridlines**, **Row and column headings**, **Zero values** and **Show Formulas** affect the current sheet. Hiding zeros leaves the numbers in calculations. Press <kbd>Ctrl+Backtick</kbd> to switch between formulas and their results.

Choose **Split horizontally**, **Split vertically** or **Split into four panes**. Click a pane or run **Next pane** to work in it. Panes in the same column scroll sideways together. Panes in the same row scroll up and down together. Drag a divider or run **Move split left**, **Move split right**, **Move split up** or **Move split down**. On a right-to-left sheet the first column starts at the right. Splitting replaces frozen panes. Choose **Remove split** to go back to one pane.

**Page Break Preview** numbers pages in print order. **Page Layout** marks page edges with a thicker border. Choose **Normal view** to hide page boundaries.

Press <kbd>F11</kbd> for **Full Screen**. Press <kbd>Esc</kbd> or choose **Exit** to leave it. **New Window** opens a second, read-only view of the current sheet. Use the arrow keys or the mouse wheel to scroll there while editing in the original window.

### Save a view under a name

A custom view remembers how the whole workbook looks, for example one view for data entry and another for printing.

1. Arrange the sheets: open one, set the zoom, freeze panes, and hide rows or columns.
2. Press <kbd>Ctrl+Shift+K</kbd> and choose **Custom views**.
3. Enter a name. Choose whether the view also keeps **Print settings** and **Hidden rows, columns and filters**.
4. Choose **Save as new view**.

Select a view and choose **Show** to go back to it. **Update selected** stores how the workbook looks now. **Delete view** removes only the view, not its sheets. If you delete a sheet, the views keep the other sheets. A view that opened with the deleted sheet then opens with the first visible one.

A sheet view keeps only this sheet: the order of its rows, its filter and its hidden rows and columns. Everybody can then have a view of the same list.

1. Filter the sheet and hide what you do not need.
2. Open **Custom views** and choose **This sheet** at the top.
3. Enter a name and choose the order of the rows, for example by one column from large to small.
4. Choose **Save as new view**. **Show** brings it back later, and one **Undo** takes that back.

XLSX and ODS files keep both kinds of views. An ODS file cannot keep a workbook view with a filter by color, and Jadawel says so before it saves. Views from Excel with settings that Jadawel cannot show stay in an XLSX file as they are.
