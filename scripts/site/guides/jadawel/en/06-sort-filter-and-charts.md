# Sort, filter, tables and charts

## Clean up a list

Open the command field with <kbd>Ctrl+Shift+K</kbd>. Each command changes ordinary cells. Use <kbd>Ctrl+Z</kbd> to undo the whole operation or <kbd>Ctrl+Y</kbd> to redo it.

- **Remove Duplicates** keeps the first matching row. Select the full rectangle so related columns move together. Check the columns to compare and turn off **My data has headers** if the first row contains data. Ignore Arabic vowel marks and kashida to match عَلِي and عـلي without changing the spelling you keep. The result counts exclude the header.
- **Text to Columns** starts in the selected column. Pick a delimiter or enter a custom character. Choose the text qualifier for quoted fields and whether repeated delimiters count as one. Switch to **Fixed width** to enter character positions such as 3, 8. Check the preview and cycle each column through General, Text, DMY, MDY, YMD or Skip. Choose Text for 007. Output goes right on left-to-right sheets and left on right-to-left sheets. Confirm before replacing existing data.
- **Flash Fill** uses a nearby example. Next to Ada Lane, enter Ada, select that example and press <kbd>Ctrl+E</kbd>. For more examples select the output range including examples and blanks. Try joining names, changing case, extracting digits or reformatting dates. Check the inferred values before saving.

## Sort and filter

1. Select the cells to sort or filter. Include the header row. One click in a column is enough: Jadawel uses the block of filled cells around it.
2. Press <kbd>Ctrl+Shift+L</kbd>, choose **Sort and filter** on the toolbar, or run **Sort and filter** from the command field.

The **Sort and filter** dialog opens. Its title shows the column and the rows it covers, for example `Region · A2–A4`.

### Sort rows

- Choose **Ascending** or **Descending** for the column in the title.
- Choose **Previous column** or **Next column** to pick another column.

The first row stays in place. Sorting moves whole rows, with every column of each row, also the columns you did not select.

For quick sorting, jadawel does not sort rows that hold merged cells, array formulas, results of a [formula that fills more than one cell](03-enter-and-edit.md#formulas-that-fill-more-than-one-cell) or hidden rows. It also does not sort a sheet with hyperlinks, or rows of which only some have a formatting rule. Give the rule all the rows first.

### Custom sort

Select the rectangle to rearrange and run **Custom sort** from the command field. Column 1 means the first column of the selection. For **Sort left to right**, enter a row number instead. **My data has headers** keeps the first row or, when sorting horizontally, the first column in place.

Choose **Cell values** or a weekday or month list in English or Arabic. For **Custom list**, type values in order, separated by commas, such as Low,Medium,High. Unlisted values follow the list. Use **Case-sensitive** to distinguish capitals. For Arabic names, **Ignore leading ال** compares الزيتون as زيتون.

In **Custom list**, choose **Next saved list** to cycle through your Fill Series lists. **Save list** adds the current order locally. Edit or delete saved lists in **Fill Series**.

For **Fill colour** or **Font colour**, enter a code such as #FF0000. This includes colours from formatting rules. For **Rule icon**, enter the Excel icon set and its zero-based index, such as 3Arrows:0. Choose whether matches come first or last.

Choose **Add** for a tie-breaker. Use **Previous** and **Next** to inspect levels, **Copy** or **Delete** to change them and **Up** or **Down** to change priority. Use <kbd>Tab</kbd> to move, <kbd>Ctrl+Enter</kbd> to sort or <kbd>Esc</kbd> to cancel. Notes, links, styles and cell rules move with the selection. Press <kbd>Ctrl+Z</kbd> once to undo the sort. Clear filters first and select cells outside tables.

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

In the form, write a number like `1234.5` or `1,234.5`, and a date like `2026-12-31`, with the year first. Arabic digits work too. Jadawel does not guess what `31/12/2026` or `1,5` means, and asks you to write it another way. For a text that looks like a number, start with an apostrophe: `'31/12/2026`. In a comparison, `007` means 7. Type `'007` to compare text. Use at most 15 significant digits for a number.

A rule covers all the cells you selected, also those that a filter hides.

### Compare numbers at a glance

Select the numbers and press <kbd>Ctrl+Shift+J</kbd>. Choose **New rule**, then pick a preset. Use <kbd>Tab</kbd> to move between controls and the arrow keys in the gallery.

- **Data bars** show gains and losses. Choose a bar color and a negative color. Turn **Gradient** off for solid bars. Press **Axis** to cycle through automatic placement, the middle of the cell and no axis. With a middle axis, −5 and 5 have equal lengths on opposite sides. A single-color bar from Excel 2007 keeps its color below zero when you turn off the gradient.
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
3. Choose **Column**, **Line**, **Pie** or **Area**. For more types, use **Next** and **Prev**, then activate the middle insert button with <kbd>Enter</kbd>. Use <kbd>Tab</kbd> to move between buttons.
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
| **Type** | Switch to any other type. See [Switch between kinds of charts](06-sort-filter-and-charts.md#switch-between-kinds-of-charts) |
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

- A pivot chart gets its data from its table. Change the table to change the chart.
- A bilingual label marks a 3D chart drawn flat on the sheet and in print. Saving without changing its type keeps the original 3D definition. Switching types can replace formatting specific to the old plot.

### More chart types and analysis

Use **Type** to switch charts. Bars grow leftward on a right-to-left sheet. Choose stacked bars, columns, lines or areas to compare contributions, or 100% stacked to compare shares. A doughnut shows shares in rings. Radar compares categories around a circle.

For scatter, put numeric X first and Y next. Choose markers, straight lines or smooth lines. For bubbles, add a third column for size. For a combination, select two or more value columns. The last becomes a line with its own second axis.

For stock, start with dates, then high, low and close in order. For OHLC, insert open before high. For either volume variant, put volume immediately after dates.

Select a series and choose **Trend line**. Try linear, exponential, logarithmic, polynomial, power or moving average. For fitted curves you can show the equation and R². Under **Error bars**, choose fixed, percentage, standard deviation, standard error or custom. Enter custom plus and minus amounts in point order, for example `2 3 / 1 2`. Choose **None** to remove a line or bars. Toggle **Chart data table** to show values below the plot.
- A chart that two sheets of a file share can be moved, but not changed. Copy it, and change the copy.

### Switch between kinds of charts

A column chart can become a waterfall, a funnel or a region map, and the other way round. The chart keeps its cells, title, legend, colors and place. Waterfall, funnel, treemap, sunburst, histogram and region map show one series. If the chart has several, Jadawel says how many would go and asks first. Choose **Change type** to keep only the first one. After you save and open the workbook again, the others cannot come back. A box and whisker chart keeps every series. Settings that the new type does not have, such as axes and trend lines, go. **Undo** brings the old chart back whole.

### Totals, distributions and hierarchies

Select the headings and data, then run a command such as **Insert Waterfall**. You can also press <kbd>Alt+F1</kbd>, use <kbd>Tab</kbd> to reach **Prev** or **Next**, and press <kbd>Enter</kbd> on the insert button for the type you want.

| Chart | How to arrange and read the data |
| --- | --- |
| **Waterfall** | Put a label beside each change. For example, start with 100, add 30, subtract 10 and enter 120 on a row named Total. Connectors follow the balance. Use **Toggle subtotal** to draw a value from zero and continue from that amount. |
| **Histogram** | Select one column of measurements with a heading. Automatic bins use Scott’s rule. Choose 5, 10 or 20 bins, or include a column of labels and use **By category** to sum the values for each label. |
| **Pareto** | The largest bars come first. Read the line against the percentage scale to see how much the first few bars account for. |
| **Box and whisker** | Use one headed column of measurements, or put repeated group names beside the measurements. The box spans the middle half. The line marks the median, the cross marks the mean and circles show outliers beyond the whiskers. |
| **Treemap** | Put broad groups first, then smaller groups and finally a positive value. For example, use region, product and sales. The area of each rectangle shows its share. |
| **Sunburst** | Use the same columns as for a treemap. Read groups from the center outwards, one ring per level. |
| **Funnel** | Put stages in process order with a non-negative count beside each. The centered bars show where the biggest drop occurs. |
| **Region map** | Put the names of countries or regions first and one column of numbers beside them. |

Run **Next chart** to hear the chart name and a summary with a screen reader. Press <kbd>Enter</kbd> to change the title, data range or type in the pane. With Arabic active or a right-to-left sheet, categories and legend entries start on the right. Save as XLSX to include the editable chart and a picture for older readers.

A region map appears in Jadawel as a list of regions with their values and colors, and Excel draws the map itself. Jadawel works offline and does not send place names to a geocoding service or download map tiles. Select the map to change its title, legend and cells. Under **Colors by value**, choose the colors for the smallest, middle and largest values. If you give an Excel map other cells, Excel looks up the places again when you open the file.

## Pictures

Jadawel shows the pictures of a workbook where the file puts them, over the cells or in a cell. They keep their size, and they are cropped, turned, mirrored and faded as the file says. PNG, JPEG, GIF, BMP, WebP, SVG, EMF and WMF pictures are shown. They are printed too.

- To go to the pictures of the sheet one after another, run **Next picture** from the command field. Jadawel selects the cell where the picture begins and says what it shows. For a picture over the cells, the screen reader reads the description. If it is blank, it reads the title or, if there is no title, the picture name.
- A picture in a cell is shown whole, as large as the cell allows. Make the row or the column larger to see more of it. The cell can be copied, moved and sorted like others. What you type there takes the place of the picture.
- For a picture in a cell, the formula field shows the word “Picture” and its description.
- A large picture can take a moment to appear. You can go on working.

To add a picture over the cells, select its starting cell. Choose **Insert Picture** on the toolbar or find it with <kbd>Ctrl+Shift+K</kbd>. Choose a PNG, JPEG or WebP file up to 12 MiB. Jadawel saves WebP as PNG for Excel. The converted file must also fit the limit. The cell keeps its value.

- Click the picture or run **Next picture**. Drag the middle to move it or a handle to resize it.
- Use the arrow keys to move. Hold <kbd>Shift</kbd> to resize or add <kbd>Ctrl</kbd> for one-pixel steps. On a right-to-left sheet, <kbd>Shift+←</kbd> makes the picture wider.
- Press <kbd>F2</kbd> or choose **Edit Picture Alt Text**. Describe what the picture conveys and press <kbd>Enter</kbd>. A screen reader announces this description when you select the picture.
- Press <kbd>Esc</kbd> to return to the cells or <kbd>Delete</kbd> to remove the picture. Use <kbd>Ctrl+Z</kbd> to undo and <kbd>Ctrl+Y</kbd> to redo.

Jadawel saves embedded worksheet pictures in XLSX and ODS files and includes them in print and PDF output. Keep the original file format to preserve picture effects.

Some pictures have a frame in their place, with their name:

- an EMF or WMF drawing with something that Jadawel cannot draw, such as a color gradient or a pattern of lines
- a damaged picture, one with more than 64 million pixels, or one whose file is larger than 32 MB
- a picture that is too much for the workbook: all pictures and charts together can take 64 MB in the file, and 128 MB when they are unpacked. The charts of all sheets are read before the first picture.
- on paper, some of the drawings, when a print has very many large SVG, EMF or WMF drawings. The print window then says that something is missing.
- a picture that is not in the file but only linked. Jadawel does not fetch it.

An animated GIF shows its first picture. An SVG drawing with text shows the picture that Excel keeps beside it. Borders, shadows and crops to a shape are not shown. A formula that brings a picture from another cell shows `#VALUE!`.

## Sparklines

Select an empty cell such as D1 and press <kbd>Alt+Shift+F1</kbd>. You can also open Insert chart and press <kbd>Tab</kbd> to reach the sparkline range.

- Enter `A1:C1` for one row or `A1:A6` for one column. Enter `A1:C6` to place six sparklines in D1 through D6. Choose Shared axis to compare rows on the same scale.
- Set the series and marker colours with six hex digits such as `376092`. Line weight is in points. Mark the high, low, first, last or negative values, or all points on a line.
- Choose Line, Column or Win/loss to apply. Win/loss shows the sign only. Right to left places the first value on the right, as on an RTL sheet.
- To edit, reopen the dialog on a sparkline. Keeping the range applies the style to its group. Clear removes only the active sparkline. Undo and Redo work for both changes.

## Shapes and text boxes

To point to a chart, select the cell where the arrow should start. Press <kbd>Ctrl+Shift+K</kbd>, choose **Insert arrow** and press <kbd>Enter</kbd>. Select another cell and use **Insert text box** to add a note. Enter the text and press <kbd>Enter</kbd>. Arabic text starts on the right. You can also insert a rectangle, ellipse or line.

- **Next shape** cycles through the objects. The screen reader announces the kind, position in the list, name, text, cell and size. A new shape is selected automatically.
- To move the selected object, go to the destination cell and run **Move shape to active cell**. For **Resize shape**, type width and height in pixels separated by a space, such as `180 90`.
- Use **Edit shape text**, **Shape fill**, **Shape outline** or **Shape text color**. Enter a color like `#205BA0` or type `-` to clear the fill or outline.
- Use **Delete shape** to remove it. Press <kbd>Esc</kbd> to cancel a dialog, <kbd>Ctrl+Z</kbd> to undo or <kbd>Ctrl+Y</kbd> to redo.

Save as XLSX to keep the drawings. Group members and stored SmartArt previews are read-only. Complex shapes can appear as rectangles. Editing an imported shape replaces its original styling with the supported settings. Unchanged objects keep their original drawing XML.

## Sales by month as a percentage of the total

Select a rectangle with headings and at least one data row. For example, select Date, Region, Sales and Cost in that order. Dates must be spreadsheet dates. Press <kbd>Ctrl+Shift+K</kbd>, choose **Create pivot table**, type `1 3 month grand slicer=2 timeline=1 chart` and press <kbd>Enter</kbd>. Each month now shows its share of the sales in the current filter. January sales of 40 and February sales of 60 give 40% and 60%.

- Count columns from 1 inside the selection. The first number groups rows and the second gives the values to sum. Use `3-4` for sales less cost. A calculation can combine two columns with `+`, `-`, `*` or `/`. Calculation errors contribute zero.
- Group by `year`, `quarter`, `month`, `day` or `hijri` for Umm al-Qura months. In Arabic the report opens right to left with Arabic month names. For numbers, `bin=20` groups values from 0 up to but excluding 20, then 20 up to 40, and so on. Use `desc` to reverse the order.
- Add `columns=2` to compare regions across the page, or `then=2` for a second row field. Use `compact` to combine labels, `outline` to show each outer label once or `tabular` to repeat it. Add `accent` for colored headings.
- Choose `sum`, `grand`, `row` or `column` for amounts or percentages of the grand, row or column total. A zero denominator gives zero. Use `difference` for change from the preceding row (zero for the first) or `running` for cumulative amounts.
- With `slicer=2`, select B1 and run **Open the list of the cell** to choose a region. With `timeline=1`, choose the first and last dates in D1 and F1. Clear an input to remove that limit. The figures and optional column chart update together. Groups without matches show zero.
- Select a figure and run **Show pivot details** from <kbd>Ctrl+Shift+K</kbd>. A new sheet lists the matching records for that group before percentage or running calculations.

Save as XLSX. Jadawel writes worksheet formulas, dropdowns and a range chart. Excel recalculates the formulas. This kind of report has no PivotTable refresh and no slicer cards. For those, use [Summarize records by field](06-sort-filter-and-charts.md#summarize-records-by-field). Create a fresh report after changing grouping keys or adding records. Leave the hidden calculation rows in place. The report supports up to 10,000 source rows, 256 fields, 50,000 source data cells and 10,000 result values. Charts support up to 12 series and 4,096 groups.

## Get data from files and folders

Press <kbd>Ctrl+Shift+K</kbd>, choose **Get Data** and press <kbd>Enter</kbd>. Type the full path and press <kbd>Enter</kbd> to read it. Jadawel puts values on a new sheet starting at A1. The first row must have a distinct, nonempty heading for each column.

- Enter a CSV or TSV path such as C:\Sales\April.csv. Arabic text can use UTF-8, UTF-16 or Windows-1256.
- For an XLSX or ODS workbook, append a vertical bar and the sheet name, as in C:\Sales\April.xlsx|Orders. You can also specify an Excel table name. Leave the name off to use the first visible sheet.
- Enter a folder path to combine up to 256 supported files in filename order. Jadawel matches columns by heading even if their order changes. Keep unrelated files and the destination workbook outside that folder.

### Repeat a data transformation

For a table in this workbook, type `table:Items` using the table’s name. For JSON, choose a single UTF-8 file up to 8 MiB containing an array of objects. Use the same keys in every object and plain strings, numbers, booleans or nulls as values. Jadawel orders the columns by key.

To run steps on every refresh, add two vertical bars after the path or table name and type a JSON array. If you selected a sheet or table in another workbook, put that name between the bars. This example cleans city names and sorts by sales.

- `table:Items||[{"TrimClean":{"column":"City"}},{"SortRows":{"column":"Sales","descending":true}}]`

Combine up to 64 steps. Use the headings as they appear after the previous step.

- `{"FilterRows":{"column":"Sales","op":"Greater","value":"10"}}` keeps sales above 10. Other comparisons are `Less`, `Equal`, `NotEqual` and `Contains`.
- `{"SelectColumns":{"columns":["City","Sales"]}}` keeps these columns in this order.
- `{"RenameColumn":{"column":"City","new":"Town"}}` changes a heading.
- `{"SplitColumn":{"column":"Code","delimiter":"-","new":"Part"}}` moves text after the first dash to an adjacent column.
- `{"ChangeType":{"column":"Sales","to":"Number"}}` reads numbers with a decimal point. Other types are `Text` and `Boolean`.
- `{"GroupByAggregate":{"key":"City","column":"Sales","op":"Sum","new":"Total"}}` totals sales for each city. You can also choose `Count`, `Average`, `Min` or `Max`.
- `{"RemoveDuplicates":{"columns":["City","Sales"]}}` keeps the first row for each pair.

### Query editor

Press <kbd>Ctrl+Shift+K</kbd> and choose **Query editor** to write the steps as a script and to combine tables.

1. Under **Source**, enter the full path of a file or folder, or `table:` and the name of a table or named range in this workbook. For a workbook file, enter the sheet under **Sheet**. To change an existing query, select it in the list instead.
2. Choose **Start with this source**. The first lines of the script appear.
3. Edit the script. **Try the steps** says how many rows and columns come out, without changing the workbook.
4. Choose **Load** for a new sheet, or **Apply** to change the selected query.

The script uses the language of Power Query. Each step has a name and works with the step before. Put a comma after each step but the last, and write the name of the last step under `in`. These two steps keep the larger orders and add a tax column.

- `Large = Table.SelectRows(Source, each [Sales] > 10 and [City] <> null),`
- `Taxed = Table.AddColumn(Large, "Tax", each if [Sales] > 100 then [Sales] * 0.15 else 0)`

You can select, remove, rename, add and change columns, filter, sort and group rows, keep or skip the first rows, and remove duplicates. Row formulas know arithmetic, comparisons, `and`, `or`, `not`, `??`, `if … then … else …` and the text functions `Text.Trim`, `Text.Upper`, `Text.Lower`, `Text.Contains`, `Text.StartsWith` and `Text.Replace`. Other functions of Power Query do not run here. The editor never goes online, and reads only the source that you name and this workbook.

To add columns from another table, choose **Merge** beside the script. Select the other table and which rows to keep, and enter the matching columns, for example `Customer`. Separate several columns with commas. If the columns have other names in the other table, enter those too. Then choose **Add the merge step**. To put the rows of another table under these, choose **Append** and **Add the append step**.

A merge reads the values that the other table has at that moment. If they change, refresh the query.

### Group and unpivot in a query

The other two tools beside the script change the shape of the table.

- **Group** makes one row for each group. Enter the columns that make the groups, choose a function such as **Sum** and a column, and name the new column. Then choose **Add the group step**. Repeat it with the same groups for another column.
- **Unpivot** turns columns into rows, for example twelve columns of months into one column of months and one of values. Enter the columns and choose **These columns** to turn them, or **All others** to keep them and turn the rest. Then choose **Add the unpivot step**. Empty cells add no rows.

If the script has remarks after `//` or between `/*` and `*/`, a tool would write the steps again without them. Jadawel asks first. Choose **Remove remarks** to go on or **Keep them** to leave the script alone.

### Record and replay sheet actions

Choose **Record sheet actions** in the command field. Enter values, clear cells, apply bold or italic, or sort rows from the filter menu on this sheet. Formulas and other commands are skipped. Choose **Save recording**, review the steps and give the recording a new name. **Cancel recording** discards the recording and keeps your edits.

Choose **Inspect and run recording** to see saved names, values and cell addresses. Enter a name to replay it on the same addresses. Sorting moves entire rows. Press <kbd>Ctrl+Z</kbd> once to undo the replay. A recording holds up to 128 actions and the recordings on a sheet share a 24 KiB limit. Save as XLSX to retain the recordings and their values. They never run on open.

### Review and refresh

Press <kbd>Ctrl+Shift+K</kbd> and choose **Queries & Connections**. Use <kbd>Page Up</kbd> and <kbd>Page Down</kbd> to review each path, destination, row count and status. Cached means the saved data is on screen. Opening this list or a workbook does not read the sources. Excel provider connections and linked workbooks appear for reference.

Enter a source number and press <kbd>Enter</kbd> to replace its imported values. To update every numbered source together, choose **Refresh All**, review the paths and press <kbd>Enter</kbd>. Press <kbd>Esc</kbd> to cancel. Only refresh paths you trust. If a file is missing or headings no longer match, the batch leaves your data unchanged. Press <kbd>Ctrl+Z</kbd> to undo a successful refresh.

Save as XLSX to keep the source paths and the steps. CSV and TSV imports without transforms also include an Excel text connection. Refresh transformed data in Jadawel. Refresh folders and workbook imports in Jadawel. Check the paths before sharing a workbook.

## Summarize records by field

Select a range with unique headings or one cell in a table. Press <kbd>Ctrl+Shift+K</kbd> and choose **Create pivot table**. Drag a heading to Rows, Columns, Values or Filters to put it last. You can also edit the field numbers directly. Number the selected columns from 1, starting at the right on a right-to-left sheet.

For Region, Product and Sales, enter `rows=1,2 values=3:sum,3:average`. Swap the row numbers to group by product first. Try `rows=1 columns=2 values=3:sum filter=1:East at=F1` for one region on the same sheet. Omit `at=F1` for a new sheet. Separate filter items with a vertical bar. Use `count` for nonempty records, `numbers` for numeric records, or `min` and `max` for extremes.

Other summaries are `product`, `stdDev`, `stdDevp`, `var` and `varp`. Add a third part to show values in another way: `values=3:sum:percentOfTotal`, or `percentOfRow`, `percentOfCol`, `percentOfParentRow`, `percentOfParentCol` and `index`. To go along a field, add its number: `values=3:sum:runTotal:1`, or `percentOfRunTotal`, `rankAscending` and `rankDescending`. `values=3:sum:diffFrom:1:East` compares each region with East, and so does `percentDiffFrom` in percent. Leave out the item to compare with the one before. The first item has none, so it stays blank.

Select the first cell marked Pivot/2 and reopen the command. Type `refresh` after source edits or `edit rows=2 values=3:max` to replace the layout. Keep the marker, sheet order and source coordinates unchanged. Undo reverses one report change. If the destination is occupied, choose another area.
Use <kbd>↑</kbd> and <kbd>↓</kbd> to choose a heading. Press <kbd>Ctrl+1</kbd> for Rows, <kbd>Ctrl+2</kbd> for Columns, <kbd>Ctrl+3</kbd> for Values or <kbd>Ctrl+4</kbd> for Filters. Assign a field again to move it to the end. Enter filter items after the colon, using `%20` for spaces or `*` for all items.

Excel saves report filters and selected items in the pivot definition for new workbooks. Select a result in a supported imported worksheet pivot and open **Create pivot table** to edit its current layout or type `refresh`. External data sources and unsupported calculations remain read-only. ODS keeps the displayed cells and refresh instructions.

### Values and calculated fields

Select a cell in a pivot table, press <kbd>Ctrl+Shift+K</kbd> and choose **PivotTable setup**. It has three parts: **Layout**, **Values** and **Calculated fields**.

- Under **Layout**, choose a field and add it to **Rows**, **Columns** or **Filters**. The buttons under each list reorder and remove fields. For a filter, select the items that it keeps.
- Under **Values**, select a value on the left, then choose its field, how to **Summarize by** and how to **Show values as**, for example as a percentage of the grand total, a running total or a rank.
- Some ways need a **Base field**, and a difference also needs a **Base item**. Choose **(previous)**, **(next)** or one item, such as a month to compare the others with. If a number and a text look the same, the list says which is which.
- Use the buttons under the list to add, reorder or delete values.
- Under **Calculated fields**, enter a name and a formula with the names of other fields, such as `=Sales-Cost`, and choose **Save field**. The formula works with the sum of each field, so `=Profit/Sales` gives the margin of the whole group, not a sum of margins. Put a name with spaces between ' marks: `='Net sales'*2`.

Choose **Apply** to change the pivot table. One **Undo** takes back everything you changed in the window.

### Slicers

A slicer is a card with the items of a field. It can filter several pivot tables together.

1. Select a cell in a pivot table and run **Slicers and timelines** from <kbd>Ctrl+Shift+K</kbd>. The pane opens beside the sheet.
2. Select a field and choose **Add slicer**.
3. Choose an item to see only that one. Hold <kbd>Ctrl</kbd> to choose several. A pale item has no records with the other filters.
4. To filter other pivot tables too, choose **Connect PivotTables** on the card and select them. They must summarize the same cells.

**Choose all items** removes the filter. Each choice is one step for **Undo**, for all connected tables. Save as XLSX to keep the slicers and use them in Excel. An ODS copy keeps the filtered numbers but not the slicers, and Jadawel says so before it saves.

### Timelines

A timeline is a slicer for dates. It shows the periods in order, and you choose one or a range.

1. In the same pane, select a field that has only dates and choose **Add timeline**.
2. Choose **Years**, **Quarters**, **Months** or **Days** on the card.
3. Choose a period. Hold <kbd>Shift</kbd> or <kbd>Ctrl</kbd> and choose another one for everything between them.

**All periods** removes the filter. A timeline can filter several pivot tables too, and is saved in the same way as a slicer.

## Group rows and columns

Select detail rows and leave the summary outside the selection. Press <kbd>Alt+Shift+Right</kbd> to group or <kbd>Alt+Shift+Left</kbd> to ungroup. Select whole columns for a column group. In right-to-left sheets the row controls appear on the right.

Choose **Hide Detail** or **Show Detail** from <kbd>Ctrl+Shift+K</kbd>, or use the minus and plus buttons. Level 1 shows summaries. Higher numbers reveal more detail. **Auto Outline** rebuilds groups from adjacent SUM and SUBTOTAL ranges. **Clear Outline** expands and removes the groups.

## Subtotals and consolidation

Sort by the grouping column. Select the headings and data, press <kbd>Ctrl+Shift+K</kbd> and choose **Subtotal**. Enter `1 2 SUM` to group by the first selected column and sum the second. Try COUNT, AVERAGE, MAX or MIN instead. Each change gets a subtotal, followed by a grand total. Select a cell in the report and choose **Remove All Subtotals** to restore the detail rows. Undo either operation with <kbd>Ctrl+Z</kbd>.

Select an empty destination and choose **Consolidate**. Enter `SUM position A1:B4; Sheet2!A1:B4` to add matching positions. Replace `position` with `top`, `left` or `both` to match headings, row labels or both. Use SUM, AVERAGE, COUNT, MAX or MIN. The result is a snapshot.

## Find a price with Goal Seek

Suppose A1 holds the selling price, A2 holds the cost per item and A3 holds the quantity. Put `=(A1-A2)*A3` in B1 to calculate profit.

Press <kbd>Ctrl+Shift+K</kbd> and choose **Goal Seek**. Enter B1 as the formula cell, 500 as the target and A1 as the changing cell. Choose **Seek**. Review the proposed price and resulting profit, then choose **Apply**. Press <kbd>Esc</kbd> to leave the original price in place. If no solution converges, check the formula, try another starting price or change the target.

Use <kbd>Tab</kbd> and <kbd>Shift+Tab</kbd> to move between fields and buttons in these dialogs. Press <kbd>Enter</kbd> to activate a button. Use <kbd>Ctrl+Z</kbd> to undo an applied change.

## Compare prices with a data table

Keep the profit example above. Leave the result cells empty. Select the complete rectangle, including headings, press <kbd>Ctrl+Shift+K</kbd> and choose **Data Table**. Use one of these layouts.

- To try prices down a column, put `=B1` in E1 and prices in D2:D5. Select D1:E5 and enter A1 as the column input. Leave the row input empty.
- To try prices across a row, put `=B1` in D2 and prices in E1:H1. Select D1:H2 and enter A1 as the row input. Leave the column input empty.
- To vary both price and quantity, put `=B1` in D1, prices in E1:H1 and quantities in D2:D5. Select D1:H5. The row input is A1 and the column input is A3.

Choose **Create**. The original inputs stay in place. Change a heading to refresh results in Automatic mode. A table can have up to 4,096 results within the calculation budget. To remove it, clear the entire results rectangle together. Save as XLSX for an Excel data table or ODS for multiple operations.

## Save and compare scenarios

Press <kbd>Ctrl+Shift+K</kbd> and choose **Scenario Manager**. Choose **New**, enter a name such as Weekend and enter `A1=12;A3=50` for the changing cells. To capture current values, enter just the addresses, as in `A1;A3`. Add a comment and choose **Add**. Each scenario holds up to 32 input cells on the current sheet.

Use **Previous** and **Next** to review saved scenarios. Choose **Save changes** after editing, **Show** to apply saved values or **Delete** and **Confirm delete** to remove a scenario. Save as XLSX to keep the scenarios.

Enter B1 under **Summary result cells** or separate several addresses with commas. Choose **Scenario Summary** for a new sheet comparing current values with each saved scenario. The summary is a snapshot. Generate it again after changes.

## Forecast a series

Select two columns of numeric data without headings, for example A2:B13. Use at least three observations at equal increasing time intervals. Press <kbd>Ctrl+Shift+K</kbd> and choose **Forecast Sheet**. Check the timeline and values ranges. Enter a later number or an end date such as `2027-06-30` and a confidence percentage such as 95.

For seasonality, enter 1 for automatic detection, 0 for nonseasonal smoothing, or a cycle length such as 4 for quarterly observations with a yearly cycle. Include at least two full cycles. Enter `linear` for a straight trend. Choose **Create** for a linked worksheet with forecasts, lower and upper bounds and a line chart below the data. The final point is the last whole time step through the end you chose.
