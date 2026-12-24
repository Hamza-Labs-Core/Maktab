# Sort, filter, tables and charts

## Sort and filter

1. Select the cells to sort or filter. Include the header row. One click in a column is enough: Jadawel uses the block of filled cells around it.
2. Press <kbd>Ctrl+Shift+L</kbd>, choose **Sort and filter** on the toolbar, or run **Sort and filter** from the command field.

The **Sort and filter** dialog opens. Its title shows the column and the rows it covers, for example `Region · A2–A4`.

### Sort rows

- Choose **Ascending** or **Descending** for the column in the title.
- Choose **Previous column** or **Next column** to pick another column.

The first row stays in place. Sorting moves whole rows, with every column of each row, also the columns you did not select.

Jadawel does not sort rows that hold merged cells, array formulas, results of a [formula that fills more than one cell](03-enter-and-edit.md#formulas-that-fill-more-than-one-cell) or hidden rows. It also does not sort a sheet with comments, hyperlinks or conditional formatting.

### Show only some values

The dialog lists the values of the column. The ticked values stay visible.

- Click a value to tick or untick it.
- Choose **Select all** or **Select none**.
- A column with many values has more than one page. Choose **Previous page** or **Next page**.
- Choose **Apply**.

The toolbar button stays highlighted while a filter is on. To end the filter, open the dialog and choose **Clear filter**.

With the keyboard: use the arrow keys to move through the values, <kbd>Space</kbd> to tick or untick, and <kbd>Enter</kbd> to apply.

### A filter made in Excel

If the sheet already has an Excel filter rule that Jadawel cannot edit, the dialog says: “This sheet uses an Excel filter rule. Hidden rows stay as saved until you clear the filter.” It offers **Clear filter** and **Cancel** only.

## Format cells as a table

A table keeps its colors, its filter and its total together, and grows when you type in the row under it.

1. Click a cell of the block, or select the cells.
2. Press <kbd>Ctrl+T</kbd>, choose **Format as table** on the toolbar, or run it from the command field.
3. Choose a color and a layout. The preview shows them on your own cells.
4. Choose **Create**.

### Colors and layouts

There are eight colors and six layouts:

- **Lines** has only lines between the rows.
- **Soft** has a tinted header.
- **Strong** has a header in the full color.
- **Titles** also colors the first column, for the names of the rows.
- **Grid** has thin lines around every cell.
- **Columns** gives every column a color of its own.

Choose **Excel** above the colors for the 60 styles of Excel, and for the styles that came with the file.

### Parts of a table

- **Header row** holds the names of the columns.
- **Total row** adds up the last column, or counts it when it holds no numbers. It leaves out rows that a filter hides. If there are cells under the table, they move down, and the cells beside it stay where they are. If that is not possible, for example because another table is below, the whole sheet gets a new row. Where such a row would split the cells beside the table, Jadawel asks you to make room first.
- **Banded rows** and **Banded columns** color every other one.
- **First column** and **Last column** make that column stand out.

### Change a table

Click a cell in the table and press <kbd>Ctrl+T</kbd> again. You can rename it, change its parts and choose another style.

**Convert to range** takes the table away. The cells keep their values and colors, and formulas that used the name of the table use its cells instead.

A table cannot hold merged cells or lie over another table.

## Colors, bars and icons from rules

An Excel file can have rules that format cells by their values. Excel calls this “conditional formatting”. Jadawel shows it: colors for high and low values, bars, icons, duplicates, dates and formulas. When you change a value, the colors change with it.

- You cannot add or change a rule in Jadawel yet. A save keeps the rules of the file.
- If Jadawel does not know a rule for sure, or it takes too long to work out, the rule shows nothing. The same is true of the rules after it in that cell. A missing color therefore does not mean that no rule applies.
- On a dark page, Jadawel makes the colors of rules darker or lighter where the text would be hard to read. The file keeps its own colors. Text that a file hides, for example an error in white on a white cell, stays hidden.
- A screen reader says that a rule formats the active cell, and which icon it has, for example “Icon 3 of 3”. Icon 1 is for the lowest values.

## Insert a chart

1. Select a header row, a column of labels, and one or more columns of numbers. For example, a column of months and a column of sales, with a heading above each.
2. Press <kbd>Alt+F1</kbd>, choose **Insert chart** on the toolbar, or run **Insert chart** from the command field.
3. Choose **Column**, **Line**, **Pie** or **Area**.
4. Choose **Cancel** to close without a chart.

A pie chart takes one column of numbers, and none of them may be negative.

- A new chart takes up to 12 columns of numbers and up to 4,096 rows.
- The chart changes when you change the numbers it reads.
- You cannot move, resize, edit or delete a chart. If it is not what you want, press <kbd>Ctrl+Z</kbd> right after you insert it.
- Save as XLSX to keep the chart in the file. See [Open and save](02-open-and-save.md).

If the selection does not fit, the dialog says: “Select headings, labels and numeric values for the chart.”
