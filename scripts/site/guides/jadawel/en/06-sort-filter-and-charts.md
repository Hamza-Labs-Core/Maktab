# Sort, filter, tables and charts

## Sort and filter

1. Select the cells to sort or filter. Include the header row. One click in a column is enough: Jadawel uses the block of filled cells around it.
2. Press <kbd>Ctrl+Shift+L</kbd>, choose **Sort and filter** on the toolbar, or run **Sort and filter** from the command field.

The **Sort and filter** dialog opens. Its title shows the column and the rows it covers, for example `Region · A2–A4`.

### Sort rows

- Choose **Ascending** or **Descending** for the column in the title.
- Choose **Previous column** or **Next column** to pick another column.

The first row stays in place. Sorting moves whole rows, with every column of each row, also the columns you did not select.

Jadawel does not sort rows that hold merged cells, array formulas, results of a [formula that fills more than one cell](03-enter-and-edit.md#formulas-that-fill-more-than-one-cell) or hidden rows. It also does not sort a sheet with comments or hyperlinks, or rows of which only some have a formatting rule. Give the rule all the rows first.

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

A rule formats cells by their values. This is called conditional formatting. When you change a value, its format changes with it.

### Add a rule

1. Select the cells.
2. Choose **Conditional formatting** on the toolbar, or run it from the command field. The rules open in the side pane.
3. Choose **New rule** and what it does.
4. Fill in the form. The preview shows the format.
5. Choose **Apply**.

| Rule | What it does |
| --- | --- |
| **Compare values** | Formats values above, below or between those you type, or equal to them |
| **Text in the cell** | Formats cells that contain a text, begin or end with it, or do not contain it |
| **Dates** | Formats dates such as today, last week or next month |
| **Blanks and errors** | Formats cells that are blank or have an error, or all the others |
| **Duplicate values** | Formats values that are there more than once, or only once |
| **Top and bottom** | Formats the highest or lowest values, for example the top 10 or the bottom 20 percent |
| **Above or below average** | Compares each value with the average of all the cells |
| **Color scale** | Gives every value a color between two or three colors |
| **Data bars** | Draws a bar in every cell. A longer bar is a higher value |
| **Icons** | Gives every value an arrow, a light, a flag or another icon |
| **Formula** | Formats cells for which the formula gives `TRUE` |

A value can also be a formula, such as `=$B$1`. Write the formula of a rule as if it were in the first cell. For the cells A2:D20, `=$D2<TODAY()` formats every row with a date in column D before today.

In the form, write a number like `1234.5` or `1,234.5`, and a date like `2026-12-31`, with the year first. Arabic digits work too. Jadawel does not guess what `31/12/2026` or `1,5` means, and asks you to write it another way. For a text that looks like a number, start with an apostrophe: `'31/12/2026`.

A rule covers all the cells you selected, also those that a filter hides.

### Change or remove rules

Choose **Conditional formatting** without a new rule to see the rules of the sheet. Click a rule, and use the buttons above the list to edit it, move it up or down, or delete it. When two rules disagree, the upper one wins.

- To use a rule for more cells, edit it and type the cells, for example `A2:A50, C2:C50`. You can also copy a cell that has the rule and paste it there, or fill from it with <kbd>Ctrl+D</kbd>.
- A copied rule usually stays one rule with more cells. Rules that compare cells with each other, such as color scales, bars, icons and top values, start again as a rule of their own when the copy is not right beside the cells of the rule.
- Some rules cannot be copied: those of a kind that Jadawel does not know, and those with a formula that names another sheet. Cells that already have such a rule keep it, and a message says when other cells did not get it. The same is true when a copy lands in more than 1,000 separate places, for example between rows that a filter hides.
- **Clear rules from selected cells** takes only these cells out of the rules.
- **Clear all rules in the sheet** removes all of them. Undo brings them back.
- **Skip later rules** in the form keeps the rules under this one away from the cells that it formats.

With the keyboard: <kbd>Tab</kbd> moves through the pane. In the list, use the arrow keys to choose a rule, <kbd>Enter</kbd> to edit it and <kbd>Delete</kbd> to delete it. <kbd>Esc</kbd> goes back to the cells.

### Good to know

- You cannot change the rules of a pivot table here. Rules of a kind that Jadawel does not know can only be moved or deleted. Both stay in the file.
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
