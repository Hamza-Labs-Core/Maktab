# Sort, filter and charts

## Sort and filter

1. Select the cells to sort or filter. Include the header row. One click in a column is enough: Jadawel uses the block of filled cells around it.
2. Press <kbd>Ctrl+Shift+L</kbd>, choose **Sort and filter** on the toolbar, or run **Sort and filter** from the command field.

The **Sort and filter** dialog opens. Its title shows the column and the rows it covers, for example `Region · A2–A4`.

### Sort rows

- Choose **Ascending** or **Descending** for the column in the title.
- Choose **Previous column** or **Next column** to pick another column.

The first row stays in place. Sorting moves whole rows, with every column of each row, also the columns you did not select.

Jadawel does not sort rows that hold merged cells, array formulas or hidden rows. It also does not sort a sheet with comments, hyperlinks or conditional formatting.

### Show only some values

The dialog lists the values of the column. The ticked values stay visible.

- Click a value to tick or untick it.
- Choose **Select all** or **Select none**.
- A column with many values has more than one page. Choose **Previous page** or **Next page**.
- Choose **Apply**.

The toolbar button stays highlighted while a filter is on. To end the filter, open the dialog and choose **Clear filter**.

With the keyboard: use the arrow keys to move through the values, <kbd>Space</kbd> to tick or untick, and <kbd>Enter</kbd> to apply.

### A filter made in Excel

If the sheet already has an Excel filter rule that Jadawel cannot edit, the dialog says: *This sheet uses an Excel filter rule. Hidden rows stay as saved until you clear the filter.* It offers **Clear filter** and **Cancel** only.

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

If the selection does not fit, the dialog says: *Select headings, labels and numeric values for the chart.*
