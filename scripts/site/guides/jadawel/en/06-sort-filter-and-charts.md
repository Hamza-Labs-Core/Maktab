# Sort, filter, tables and charts

## Sort and filter

1. Select the cells to sort or filter. Include the header row. One click in a column is enough: Jadawel uses the block of filled cells around it.
2. Press <kbd>Ctrl+Shift+L</kbd>, choose **Sort and filter** on the toolbar, or run **Sort and filter** from the command field.

The **Sort and filter** dialog opens. Its title shows the column and the rows it covers, for example `Region · A2–A4`.

### Sort rows

- Choose **Ascending** or **Descending** for the column in the title.
- Choose **Previous column** or **Next column** to pick another column.

The first row stays in place. Sorting moves whole rows, with every column of each row, also the columns you did not select.

Jadawel does not sort rows that hold merged cells, array formulas, results of a [formula that fills more than one cell](03-enter-and-edit.md#formulas-that-fill-more-than-one-cell) or hidden rows. It also does not sort a sheet with hyperlinks, or rows of which only some have a formatting rule. Give the rule all the rows first.

### Show only some rows

Choose what to look for at the top of the dialog, and then **Apply**. Rows that do not match are hidden, not deleted. Go to another column with **Previous column** or **Next column** and filter that one too: then only rows that match both stay.

- **Values** lists what the column holds. Tick what should stay. Dates are in years, months and days: click the arrow of a year to open it, or tick the whole year.
- **Condition** compares each cell with what you type: is, is not, greater or less than, contains, begins with, ends with. Choose **And** or **Or** for a second condition. A condition that is empty stands for blank cells. In a text, `*` stands for any characters and `?` for one.
- **Top** shows the largest or smallest numbers, by number or by percent, or those above or below the average.
- **Date** shows a period such as last month or this year, or one month or quarter of any year. Weeks begin on Sunday.
- **Color** shows the rows in which a cell or its text has a color. The colors of tables and formatting rules count too.

For example, to see only orders over 1,000 from last month, choose **Condition**, **is greater than** and `1000` for the amounts, and **Apply**. Open the dialog again on the dates, and choose **Date**, **Last month** and **Apply**.

The toolbar button stays highlighted while a filter is on. To end the filter, open the dialog and choose **Clear filter**.

### Search the values

Type in the field above the list. The search does not tell apart letters with and without Arabic marks, or the forms of alef: `احمد` also finds `أحمد`. Months are found by their names. What is found is ticked, and **Apply** shows only that.

In the values list, use the up and down arrows to move and <kbd>Space</kbd> to tick or untick a value. In English, press the right arrow to open a year or month and the left arrow to close it. In Arabic, the arrows work in reverse. The screen reader announces whether the group is expanded or collapsed and whether all, some or none of its dates are selected. Press <kbd>Enter</kbd> to apply the selection.

### Bring a filter up to date

After an edit, a hidden row appears if it now matches the filter. A visible row that no longer matches stays until you choose **Reapply** in the dialog, or run **Reapply filter** from the command field. Inserting or deleting rows or columns also looks at all rows again. With a heavy filter, such as one over very many rows or long texts, a hidden row may stay hidden until you choose **Reapply**.

Filters by the largest or smallest numbers, by the average, or by a period such as **Last month** keep the limits they had when you applied them. Choose **Reapply** to use the current numbers and date.

### Copy the rows that match

When one filter is not enough, write the conditions in cells and copy the rows that match them:

1. In empty cells, type the title of a column, just as it is in the list, and the condition under it, such as `>1000`, `<>Cairo` or `Cairo`. A text alone finds what begins with it. Conditions in one row must all be true. Of several rows, one is enough.
2. Click a cell of the list and run **Copy matching rows** from the command field, or choose **Copy rows** in the dialog.
3. Type the cells with the conditions, and the cell for the copy. It needs empty cells beside the list, on the same sheet.
4. Tick **Copy repeated rows only once** if you want each row once. Choose **Copy**.

The copy has the values and formats of the rows, not their formulas. Rows that a filter hides are not copied.

### A filter made in Excel

Jadawel opens the filters of Excel and saves its own so that Excel shows the same ones. A filter by icon, or by hours and minutes, stays in the file but cannot be changed. Then the dialog says: “This sheet uses an Excel filter rule. Hidden rows stay as saved until you clear the filter.” It offers **Clear filter** and **Cancel** only.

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

### Compare numbers at a glance

Select the numbers and press <kbd>Ctrl+Shift+J</kbd>. Choose **New rule**, then pick a preset. Use Tab to move between controls and the arrow keys in the gallery.

- **Data bars** show gains and losses. Choose a bar color and a negative color. Turn **Gradient** off for solid bars. Press **Axis** to cycle through automatic placement, the middle of the cell and no axis. With a middle axis, −5 and 5 have equal lengths on opposite sides.
- **Color scale** lets you change the two end colors and the optional middle color. Use the lowest or highest value, a number, a percentage of the range, a percentile or a formula such as `=$B$1`. The 50th percentile is the median.
- **Icons** include arrows, lights, ratings, flags, stars, triangles and boxes. Set each cutoff and choose whether a value exactly at the cutoff gets the higher icon.

On right-to-left sheets, icons start on the right and bars grow in the opposite direction. A screen reader announces the icon rank or the percentage of the cell covered by a bar. Choose **Apply**. Use <kbd>Ctrl+Z</kbd> to undo and <kbd>Ctrl+Y</kbd> to redo.

### Change or remove rules

Choose **Conditional formatting** without a new rule to see the rules of the sheet. Click a rule, and use the buttons above the list to edit it, move it up or down, or delete it. When two rules disagree, the upper one wins.

Turn on **Selection only** to show rules that touch any selected area. The list follows the selection. Turn it off to see the entire sheet. Moving a rule swaps it with the next visible rule in that direction. Hidden rules keep their priorities. Editing or deleting a listed rule affects its whole range.

Choose **Duplicate rule** to put a copy first. Choose **Edit rule** to change its cells or condition. For example, make a **Text in the cell** rule that contains `عاجل`, duplicate it, then change the copy to match `مكتمل` and choose a different fill. Use <kbd>Ctrl+Z</kbd> to undo or <kbd>Ctrl+Y</kbd> to redo.

For a rule with a format, choose a fill, ink, bold, italic, underline, strikethrough or border. Under **Number format**, choose a number or percentage, or **Cell format** to inherit the cell’s format. Check the preview before applying.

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

- A new chart takes up to 12 columns of numbers and up to 4,096 rows. You can give it more cells later: up to 64 series of 32,000 values. See **Change a chart** below.
- The chart changes when you change the numbers it reads.
- Save as XLSX to keep the chart in the file. See [Open and save](02-open-and-save.md).

If the selection does not fit, the dialog says: “Select headings, labels and numeric values for the chart.”

## Move, resize, copy or delete a chart

Click a chart to select it. It gets an outline with handles.

- Drag the chart to move it.
- Drag an edge or a corner to resize it. <kbd>Esc</kbd> while you drag puts it back.
- Copy, cut and paste it with <kbd>Ctrl+C</kbd>, <kbd>Ctrl+X</kbd> and <kbd>Ctrl+V</kbd>. <kbd>Ctrl+D</kbd> makes a copy right beside it.
- Press <kbd>Delete</kbd> to delete it. <kbd>Ctrl+Z</kbd> brings it back.

A copied chart can be pasted on any sheet of the same window, and the copy shows the same cells. Another program gets the names and numbers of the chart. If you insert, delete or move cells after you copied it, copy it again.

With the keyboard, run **Next chart** from the command field. A screen reader says the type and the title of the chart. The arrow keys move it, and <kbd>Shift</kbd> with an arrow key resizes it. With <kbd>Ctrl</kbd> too, the steps are smaller. <kbd>Tab</kbd> goes to the next chart, and <kbd>Esc</kbd> back to the cells.

## Change a chart

Double-click a chart, or select it and press <kbd>Enter</kbd>. You can also run **Change chart** from the command field. The settings open in the side pane:

| Setting | What it does |
| --- | --- |
| **Type** | Column, line, area or pie |
| **Title** | The text above the chart. Leave it empty for no title |
| **Legend** | Where the names of the series are, or none |
| **Show values on the chart** | Writes the number at every point. A pie chart shows percentages |
| **Data range** | The cells of the chart, with names in the first row and column. **Use the selected cells** fills it in |
| **Series** | Add, delete, reorder and color the lines, columns or areas, and choose the cells of their names and values |
| **Horizontal axis** and **Vertical axis** | Show or hide an axis and its grid lines, give it a title, and set the smallest and largest value and the step |
| **Start from the right** | Puts the first category on the right, as in a new chart on a right-to-left sheet |
| **Number format** | How the numbers of the axis look. The last choice writes Arabic digits |

The chart previews valid entries as you type. An incomplete range or invalid number shows the last applied setting. Press <kbd>Enter</kbd> or leave the field to apply the edit. **Undo** reverses the whole edit in one step, and **Redo** restores it. While dragging a chart or a resize handle, press <kbd>Esc</kbd> before releasing the mouse to cancel. If Jadawel does not know whether the comma in a number like `1,500` separates thousands, it asks you to write the number without it.

The name of a series is a text or a cell. For a cell, start with an equal sign: `=B1`.

### Good to know

- Jadawel changes only the settings that you change. Others that the file has, such as trend lines or rounded corners, stay in it, even if Jadawel does not draw them. When you change the type of a chart, the colors and the values at the points stay, and so do the width and dashes of lines in line and area charts. Settings that the new type does not have go away, and so do shadows and other effects of the series. In a line or area chart, the colors of single points go away, too.
- In a chart of another type, such as a doughnut or points, you can change the title and the legend, but not the data or the type. The same is true of a chart with two types in one, and of a pivot chart.
- A chart that two sheets of a file share can be moved, but not changed. Copy it, and change the copy.

## Pictures

Jadawel shows the pictures of a workbook where the file puts them, over the cells or in a cell. They keep their size, and they are cropped, turned, mirrored and faded as the file says. PNG, JPEG, GIF, BMP, WebP, SVG, EMF and WMF pictures are shown. They are printed too.

- To go to the pictures of the sheet one after another, run **Next picture** from the command field. Jadawel selects the cell where the picture begins and says what it shows. For a picture over the cells, the screen reader reads the description. If it is blank, it reads the title or, if there is no title, the picture name.
- A picture in a cell is shown whole, as large as the cell allows. Make the row or the column larger to see more of it. The cell can be copied, moved and sorted like others. What you type there takes the place of the picture.
- For a picture in a cell, the formula field shows the word “Picture” and its description.
- A large picture can take a moment to appear. You can go on working.

You cannot insert, move, resize or edit pictures. The file you save keeps the original ones.

Some pictures have a frame in their place, with their name:

- an EMF or WMF drawing with something that Jadawel cannot draw, such as a color gradient or a pattern of lines
- a damaged picture, one with more than 64 million pixels, or one whose file is larger than 32 MB
- a picture that is too much for the workbook: all pictures and charts together can take 64 MB in the file, and 128 MB when they are unpacked. The charts of all sheets are read before the first picture.
- on paper, some of the drawings, when a print has very many large SVG, EMF or WMF drawings. The print window then says that something is missing.
- a picture that is not in the file but only linked. Jadawel does not fetch it.

An animated GIF shows its first picture. An SVG drawing with text shows the picture that Excel keeps beside it. Borders, shadows and crops to a shape are not shown. A formula that brings a picture from another cell shows `#VALUE!`.

## Sparklines

Select an empty cell such as D1 and press <kbd>Alt+Shift+F1</kbd>. You can also open Insert chart and tab to the sparkline range.

- Enter `A1:C1` for one row or `A1:A6` for one column. Enter `A1:C6` to place six sparklines in D1 through D6. Choose Shared axis to compare rows on the same scale.
- Set the series and marker colours with six hex digits such as `376092`. Line weight is in points. Mark the high, low, first, last or negative values, or all points on a line.
- Choose Line, Column or Win/loss to apply. Win/loss shows the sign only. Right to left places the first value on the right, as on an RTL sheet.
- To edit, reopen the dialog on a sparkline. Keeping the range applies the style to its group. Clear removes only the active sparkline. Undo and Redo work for both changes.

## Shapes and text boxes

To point to a chart, select the cell where the arrow should start. Press <kbd>Ctrl+K</kbd>, choose **Insert arrow** and press <kbd>Enter</kbd>. Select another cell and use **Insert text box** to add a note. Enter the text and press <kbd>Enter</kbd>. Arabic text starts on the right. You can also insert a rectangle, ellipse or line.

- **Next shape** cycles through the objects. The screen reader announces the kind, position in the list, name, text, cell and size. A new shape is selected automatically.
- To move the selected object, go to the destination cell and run **Move shape to active cell**. For **Resize shape**, type width and height in pixels separated by a space, such as `180 90`.
- Use **Edit shape text**, **Shape fill**, **Shape outline** or **Shape text color**. Enter a color like `#205BA0` or type `-` to clear the fill or outline.
- Use **Delete shape** to remove it. Press <kbd>Esc</kbd> to cancel a dialog, <kbd>Ctrl+Z</kbd> to undo or <kbd>Ctrl+Y</kbd> to redo.

Save as XLSX to keep the drawings. Group members and stored SmartArt previews are read-only. Complex shapes can appear as rectangles. Editing an imported shape replaces its original styling with the supported settings. Unchanged objects keep their original drawing XML.

## Sales by month as a percentage of the total

Select a rectangle with headings and at least one data row. For example, select Date, Region, Sales and Cost in that order. Dates must be spreadsheet dates. Press <kbd>Ctrl+K</kbd>, choose **Create pivot table**, type `1 3 month grand slicer=2 timeline=1 chart` and press <kbd>Enter</kbd>. Each month now shows its share of the sales in the current filter. January sales of 40 and February sales of 60 give 40% and 60%.

- Count columns from 1 inside the selection. The first number groups rows and the second gives the values to sum. Use `3-4` for sales less cost. A calculation can combine two columns with `+`, `-`, `*` or `/`. Calculation errors contribute zero.
- Group by `year`, `quarter`, `month`, `day` or `hijri` for Umm al-Qura months. In Arabic the report opens right to left with Arabic month names. For numbers, `bin=20` groups values from 0 up to but excluding 20, then 20 up to 40, and so on. Use `desc` to reverse the order.
- Add `columns=2` to compare regions across the page, or `then=2` for a second row field. Use `compact` to combine labels, `outline` to show each outer label once or `tabular` to repeat it. Add `accent` for colored headings.
- Choose `sum`, `grand`, `row` or `column` for amounts or percentages of the grand, row or column total. A zero denominator gives zero. Use `difference` for change from the preceding row (zero for the first) or `running` for cumulative amounts.
- With `slicer=2`, select B1 and run **Open the list of the cell** to choose a region. With `timeline=1`, choose the first and last dates in D1 and F1. Clear an input to remove that limit. The figures and optional column chart update together. Groups without matches show zero.
- Select a figure and run **Show pivot details** from <kbd>Ctrl+K</kbd>. A new sheet lists the matching records for that group before percentage or running calculations.

Save as XLSX. Jadawel writes worksheet formulas, dropdowns and a range chart. Excel recalculates the formulas. Excel PivotTable Refresh and native slicer objects are unavailable. Create a fresh report after changing grouping keys or adding records. Leave the hidden calculation rows in place. The report supports up to 10,000 source rows, 256 fields, 50,000 source data cells and 10,000 result values. Charts support up to 12 series and 4,096 groups.

## Get data from files and folders

Press <kbd>Ctrl+K</kbd>, choose **Get Data** and press <kbd>Enter</kbd>. Type the full path and press <kbd>Enter</kbd> to read it. Jadawel puts values on a new sheet starting at A1. The first row must have a distinct, nonempty heading for each column.

- Enter a CSV or TSV path such as C:\Sales\April.csv. Arabic text can use UTF-8, UTF-16 or Windows-1256.
- For an XLSX or ODS workbook, append a vertical bar and the sheet name, as in C:\Sales\April.xlsx|Orders. You can also specify an Excel table name. Leave the name off to use the first visible sheet.
- Enter a folder path to combine up to 256 supported files in filename order. Jadawel matches columns by heading even if their order changes. Keep unrelated files and the destination workbook outside that folder.

### Review and refresh

Press <kbd>Ctrl+K</kbd> and choose **Queries & Connections**. Use <kbd>Page Up</kbd> and <kbd>Page Down</kbd> to review each path, destination, row count and status. Cached means the saved data is on screen. Opening this list or a workbook does not read the sources. Excel provider connections and linked workbooks appear for reference.

Enter a source number and press <kbd>Enter</kbd> to replace its imported values. To update every numbered source together, choose **Refresh All**, review the paths and press <kbd>Enter</kbd>. Press <kbd>Esc</kbd> to cancel. Only refresh paths you trust. If a file is missing or headings no longer match, the batch leaves your data unchanged. Press <kbd>Ctrl+Z</kbd> to undo a successful refresh.

Save as XLSX to keep the source paths. CSV and TSV imports also include an Excel text connection. Refresh folders and workbook imports in Jadawel. Check the paths before sharing a workbook.
