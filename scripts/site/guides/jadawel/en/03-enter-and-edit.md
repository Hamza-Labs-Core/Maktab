# Enter and edit data

## Type in a cell

1. Click a cell.
2. Start typing. The text appears in the cell.
3. Press <kbd>Enter</kbd>.

Pressing <kbd>Enter</kbd> moves down one row. Pressing <kbd>Tab</kbd> moves to the next column. Hold <kbd>Shift</kbd> to go the other way. An arrow key keeps what you typed too, and goes to the next cell on that side. With <kbd>Shift</kbd> it keeps the text and extends the selection. If a formula is not finished, the arrow key stays in the text.

On a right-to-left sheet, the left arrow moves from A1 to B1, even with English menus. In a cell formatted as text or a table header, typing a new label such as `=A1+` and pressing an arrow keeps the label exactly as typed.

To leave a cell without keeping what you typed, press <kbd>Esc</kbd>. <kbd>Ctrl+Z</kbd> does the same: it drops everything you typed since you opened the cell.

## Protect a sheet or the workbook

1. Select the input cells. Press <kbd>Ctrl+Shift+K</kbd> and choose **Unlock Cells**. Cells start locked. Use **Lock Cells** to reverse this choice.
2. For formulas that should show only their results, select them and choose **Hide Formulas When Protected**. **Show Formulas When Protected** reverses this setting.
3. Open the command palette again and choose **Protect Sheet**. Enter an optional password. Check the actions people may use. Leave **Select unlocked cells** checked for a form. Use <kbd>Tab</kbd> to move, <kbd>Space</kbd> to toggle a box, then choose **Apply**.
4. To keep the sheet names, order and visibility fixed, choose **Protect Workbook Structure**. It can have its own password. Save as XLSX.

Choose **Unprotect Sheet** or **Unprotect Workbook Structure** and enter the matching password if you set one. Changing protection clears undo history. Keep a copy of each password. To require a password to open the file, use **Save with password**.

## Fill in a protected form

Use the arrow keys to reach an unlocked cell, type your answer and press <kbd>Enter</kbd>. If Jadawel says the cell is locked, press <kbd>Esc</kbd> and choose another cell. A hidden formula shows its result in the grid and leaves the formula bar empty while the sheet is protected.

Saving as `.xlsx` keeps the sheet and workbook protection, unlocked cells, hidden formulas and ranges with special permissions. Use Excel to edit a locked range that requires permission or a password. When the workbook structure is protected, you cannot add, remove, move, rename, copy, hide or show sheets.

## Select several areas

Cells that are not next to each other can be selected together, to format them, clear them or add them up:

- Hold <kbd>Ctrl</kbd> and click or drag over more cells. This works on the headers of columns and rows too.
- With the keyboard, select the first cells and press <kbd>Shift+F8</kbd>. Go to the next cells with the arrow keys, and hold <kbd>Shift</kbd> to select more than one. Press <kbd>Shift+F8</kbd> again to keep a single cell and go on. <kbd>Esc</kbd> finishes, and the cells stay selected.
- Type the areas in the name box, with a comma between them: `A1:A5,C3`. See [Jump to a cell](07-find-and-copy.md#jump-to-a-cell).

The status bar shows how many areas are selected, and the sum of all their cells. A cell that is in two areas counts once. Formatting, conditional formatting, **Clear contents**, **Merge cells** and the size of rows and columns work on all areas, and one <kbd>Ctrl+Z</kbd> takes it back.

- Cut, paste, fill, sort, filter, tables, charts, **Copy formatting**, adding or deleting rows and columns, and showing hidden ones need one area. Jadawel says so.
- Clicking a selected cell again with <kbd>Ctrl</kbd> does not take it out of the selection. Click without <kbd>Ctrl</kbd> to start again.

## Edit a cell

- Double-click the cell, or select it and press <kbd>F2</kbd>. Change the text, then press <kbd>Enter</kbd>.
- Click in the formula bar. Change the text, then press <kbd>Enter</kbd>.
- Click another cell. What you typed is kept.

Here the arrow keys move through the text, and do not leave the cell. Press <kbd>F2</kbd> while you type to switch between the two. The status bar says **Enter** when the arrows go to the next cell, and **Edit** when they move through the text.

## Pick the cells of a formula

You do not have to type `B2` yourself. Type `=`, and then point at the cell:

1. Type `=SUM(`.
2. Click the first cell and drag to the last one. Or press an arrow key to go there, and hold <kbd>Shift</kbd> for more cells.
3. Type `)` and press <kbd>Enter</kbd>.

- This works wherever a cell can stand: after `=`, after a sign such as `+`, after `(` and between arguments. A dashed frame marks the cells, and the status bar says **Point**.
- Another click or arrow takes a different cell. Typing a sign such as `+` keeps it, and you can pick the next one.
- <kbd>Ctrl</kbd> with an arrow goes to the edge of the filled cells.
- Click the header of a column or a row for all of it, as in `=SUM(B:B)`.
- After <kbd>F2</kbd>, a double-click or a click in the formula bar, the mouse picks cells and the arrows move through the text. Press <kbd>F2</kbd> again to pick with the arrows.
- For a cell of another sheet, click that sheet in the list, or press <kbd>Ctrl+Page Up</kbd> or <kbd>Ctrl+Page Down</kbd>. The formula stays open in the formula bar. Pick the cell there, and it gets the name of the sheet: `=Prices!B2`.
- Drag from B2 to C4 on **My Sheet** to insert `='My Sheet'!B2:C4`. Jadawel adds the quotes for you. Type `+` before picking on another sheet to keep the first reference. Without the operator, the new pick replaces it.
- The status bar and screen reader identify the picked cells and their sheet. If the formula is complete and the caret is after the last value, choosing a sheet saves the formula and opens that sheet.
- <kbd>Enter</kbd> keeps the formula and <kbd>Esc</kbd> drops it. Both bring you back to its cell. The status bar says which cell that is while you are on another sheet.

If something is missing in a formula, <kbd>Enter</kbd> does not store it. The cell stays open, the caret goes to that place, and a line at the bottom of the grid says what is missing. Brackets that are only missing at the end are added for you: `=SUM(A1:A5` becomes `=SUM(A1:A5)`. After a comma, a value comes first. To leave without the formula, press <kbd>Esc</kbd>.

## Get help with a formula

You do not have to know the names of the functions. Type `=` and the first letters, such as `=su`:

1. A list shows the functions, names and tables that fit, with a short note.
2. Press <kbd>Tab</kbd> for the first one. For another one, press <kbd>↓</kbd> and then <kbd>Tab</kbd> or <kbd>Enter</kbd>, or click it.
3. After the bracket, a card shows what the function needs. The part you are typing is in bold, and parts in `[ ]` can be left out.

- For some parts there is a list of values to choose from, for example `FALSE` for an exact match in `VLOOKUP`.
- The cells of the formula get colored frames on the grid. The card shows which color belongs to which cells.
- <kbd>Enter</kbd> stores the formula as you typed it, unless you chose something in the list. <kbd>Esc</kbd> leaves the cell, also when there is a list.
- To type without the help, click the **Hide help** button in the card. It comes back with the next cell.

To look for a function, click **Insert function** beside the formula bar, or press <kbd>Shift+F3</kbd>. Type a name, or what you want to do, such as `average`. For each function there is a note and an example with its result. **Insert** writes it in the formula.

The list has only functions that Jadawel can work out.

## Convert Roman numerals

Enter `=ROMAN(1999)` in `A1` to get the text `MCMXCIX`. The second argument sets the form from classic (0) to simplified (4). For example, `=ROMAN(499,0)` gives `CDXCIX` and `=ROMAN(499,4)` gives `ID`.

Use `=ARABIC(A1)` or `=ARABIC("MCMXCIX")` to get the number `1999` back. You can use it in calculations, so `=ARABIC(A1)+1` gives `2000`. ARABIC returns a numeric value. Display settings determine how the digits look.

## Web data and pictures

`=ENCODEURL("a b")` gives `a%20b`. It encodes text locally, including Arabic letters. If A1 contains XML, `=FILTERXML(A1,"//item")` lists the matching values down the column. You can use child paths, a leading `//`, `*`, positions such as `[2]`, attribute tests such as `[@id='a']`, and a final `/@id` or `/text()`. Invalid XML or no matches gives `#VALUE!`. Other XPath features may need Excel.

For `=IMAGE(A1,"Photo")`, put an HTTPS picture address in A1 on the same sheet or use a quoted address. Select the formula cell and press <kbd>F9</kbd> or choose **View link**. Review the address. Press <kbd>Esc</kbd> to cancel, or <kbd>Tab</kbd> then <kbd>Enter</kbd> to open it in your browser. Only open sites you trust. Opening or recalculating the workbook makes no request.

`CUBEVALUE` and the other `CUBE` functions, `WEBSERVICE`, `STOCKHISTORY`, `RTD`, `CALL` and `TRANSLATE` keep the result saved in the file. Select the cell to read or hear the explanation. The value can be out of date. Refresh it in Excel with access to the required service or internet connection. Jadawel never runs a program named in a formula.

## Add up numbers

1. Select the cell under a column of numbers, or at the end of a row.
2. Click **AutoSum** on the toolbar, or press <kbd>Alt+=</kbd> (<kbd>Option+=</kbd> on a Mac).
3. A dashed frame shows which numbers are added up. If they are not the right ones, pick others with the mouse or the arrow keys.
4. Press <kbd>Enter</kbd>.

- Select several columns or rows of numbers, and the totals are written at once in the empty cells below or beside them. One <kbd>Ctrl+Z</kbd> takes them back.
- The total looks like the first number it adds up, for example with a currency, unless its cell has a number format already.
- Under a table, **AutoSum** adds its total row, with a sum in the columns that you selected. If there is something right under the table, it moves down to make room.
- Rows that a filter hides are left out of the total. Dates are not added up. If there are dates between the selected numbers, Jadawel asks you to select only the numbers.
- You can select up to 250,000 cells at once.
- If there is something in the cells for the totals already, Jadawel says so and changes nothing.

To see a sum without a formula, select the numbers. The status bar shows their sum, average, smallest and largest number.

## What the text becomes

- A number such as `42`, `3.5`, `1,000` or `5%` becomes a number. Arabic digits work too. If Jadawel cannot read the region of your computer, `1,500` stays text. See [Decimals with a comma](03-enter-and-edit.md#decimals-with-a-comma) for regions that write `1,5`.
- `31/12/2026` becomes a date, with the day and the month in the order of your computer's region. `2026-12-31` and `31 Dec 2026` are the same everywhere. An impossible date, such as `30/2/2026`, stays text. If your computer uses the Hijri calendar, `31/12/26` stays text too, so write the year with four digits. With another calendar that is not Gregorian, such as the Buddhist one, write the year first or the name of the month, and use the Gregorian year.
- Type `8:30`, `20:30` or `8:30 pm` for a time. If you then type `30:00`, the cell shows all 30 hours. A sum of times such as `=SUM(A1:A3)` also shows all the hours once it reaches 24. If you chose `h:mm` yourself, 30 hours appears as `6:00`. Choose `[h]:mm` to see the total.
- A cell without a number format gets one that suits what you typed: `1,000` keeps its comma and `5%` its sign. Numbers with a comma show at most two decimals, so `1,234.567` shows `1,234.57`. The cell keeps the whole number.
- A column grows if a number, a date or a time that you type does not fit in it. Decimals of a number without a format do not count, because they are rounded to the width. A width that you set yourself stays. See [Numbers in a narrow column](05-sheets-rows-and-columns.md#numbers-in-a-narrow-column).
- In a cell that shows percentages, `10` means 10%. A number below 1 is a part of the whole there, so `0.1` is also 10%.
- A date typed in a cell with a time gets a date format, and a time typed in a cell with a date gets a time format. Otherwise the cell keeps the format it has.
- `TRUE` or `FALSE` becomes a true or false value.
- Text that starts with `=` becomes a formula, for example `=A1*3`.
- A formula can use whole columns and rows: `=SUM(A:A)` adds up column A, and `=SUM(4:4)` row 4. Only the cells that are filled are read.
- Whole columns also work with a condition: `=SUM((A:A="Fig")*B:B)` adds up column B where column A says Fig. Outside a function they mean one cell: `=A:A*2` doubles the cell of column A in the same row.
- Text that starts with `'` stays text, for example `'00123` or `'1/2/2026`. The apostrophe is not shown in the cell.
- In a cell with the **Text** number format, everything you type stays text, formulas too. A formula that is already there can still be edited.
- A number with a leading zero, such as `00123`, stays text.
- Anything else stays text.

## Decimals with a comma

In many regions `1,5` is one and a half, for example in Morocco, Algeria, Tunisia, Germany and France. Jadawel follows the region that is set on your computer.

- Type `1,5` or `1.234,56`. If your region puts a space between the thousands, type `1 234,56`.
- `1.5` stays text there, because it is not a number in that region.
- Cells, the formula bar, the status bar, charts and conditional formatting show numbers the same way. Best fit columns counts these signs too.
- In a formula, `;` replaces `,` between the arguments: `=ROUND(1,25;1)` or `=TIME(18;30;0)`. The columns of a list in braces have `\` between them: `={1,5\2;3\4}`.
- In a condition in quotes, write a point: `=COUNTIF(A1:A9;">1.5")`. Or use a cell: `">"&B1`. With `">1,5"` the formula shows `#UNKNOWN!`.
- Number format codes stay the same everywhere: `#,##0.00` shows `1.234,50`.
- The file does not change. Somebody in another region sees `1.5` and `=ROUND(1.25,1)`.
- Joining a number to text with `=A1&" kg"` still uses a point. To use your decimal mark, use `TEXT`. CSV and TSV use a point by default. For decimal commas, turn on **Decimal comma in CSV and TSV** in the File menu before opening or exporting a file.

## Formulas that fill more than one cell

Some formulas give a list or a small table. Type the formula in one cell and Jadawel fills the cells beside and below it.

- `=FILTER(A2:C20,B2:B20>10)`: the rows where column B is more than 10.
- `=SORT(A2:C20,2,-1)`: the rows, sorted by the second column, largest first.
- `=SORTBY(A2:A20,B2:B20)`: the names in column A, in the order of column B.
- `=UNIQUE(A2:A20)`: every value once.
- `=SEQUENCE(12)`: the numbers 1 to 12.
- `=XLOOKUP("Fig",A2:A20,B2:C20)`: both cells of the row that has Fig in column A.
- `=LET(x,SUM(B2:B20),x+x*15%)`: a total with 15% on top. `x` is a name you choose.

How the result behaves:

- When the source changes, the result grows or shrinks with it.
- `C1#` means the whole result of the formula in C1, for example `=SUM(C1#)`.
- Select any cell of the result to see a frame around all of it. The status bar names the cell with the formula.
- To change or delete the result, change or delete the formula in its first cell.
- If something is in the way, the formula shows `#SPILL!` and nothing is overwritten. Clear the cells or move the formula, and the result appears. Merged cells and tables are in the way too.
- `FILTER` shows `#CALC!` when no row fits. Add a text for that case: `=FILTER(A2:A20,B2:B20>10,"none")`.

Excel 2021 and later, and Excel for Microsoft 365, open these formulas the same way.

## Reshape a range

Suppose A2:C20 contains names, quantities and prices. Enter these formulas outside the source range. Type the first letters of a function and press <kbd>Tab</kbd> to accept a suggestion. The screen reader announces the current argument.

- `=TAKE(A2:C20,-3)` keeps the last three rows. `=DROP(A2:C20,1)` skips the first. Leave the row count empty to work only on columns, as in `=TAKE(A2:C20,,1)`.
- `=CHOOSECOLS(A2:C20,-1,1)` shows prices followed by names. `=CHOOSEROWS(A2:C20,1,-1)` shows the first and last rows.
- `=HSTACK(A2:A20,C2:C20)` places the lists side by side. `=VSTACK(A2:C10,A11:C20)` places the second list below the first. Shorter ranges are padded with `#N/A`.
- `=EXPAND(A2:C20,20,4,0)` fills the new cells with zero. Omitting the last argument gives `#N/A`. A smaller target gives `#VALUE!`.
- `=TOCOL(A2:C20,3,TRUE)` reads down each column into one list. `=TOROW(A2:C20)` reads across each row into one row. The second argument keeps everything (`0`), skips blanks (`1`), skips errors (`2`) or skips both (`3`).
- `=WRAPROWS(A2:A20,4,"")` puts four names per row. `=WRAPCOLS(A2:A20,4)` puts four per column. Unused cells show `#N/A` unless you supply a replacement.
- `=TRANSPOSE(A2:C20)` swaps rows and columns. `=TRIMRANGE(A1:D21)` removes empty outer rows and columns. For rows and then columns, use `0` for neither edge, `1` for the start, `2` for the end or `3` for both (the default).

On a right-to-left sheet, column A is first on the right. Press <kbd>←</kbd> to move from A to B. The frame follows the entire result. If you see `#SPILL!`, clear the blocking cells. Older versions of Excel may lack some of these functions.

## Write your own function

Type `=LAMBDA(x,x*2)(4)` and press <kbd>Enter</kbd>. The result is 8. In **Name Manager**, save `=LAMBDA(عدد,عدد*2)` as `ضعف`. Then use `=ضعف(B2)`. A function can call itself. Give it a stopping condition. Deep or repeated calls can return `#NUM!`.

Use brackets for an optional argument. In `=LAMBDA(x,[y],IF(ISOMITTED(y),x,x+y))(5)`, leaving out y gives 5.

Leave adjacent cells free for results that fill several cells.

- `=MAP(B2:B6,LAMBDA(x,x*2))` doubles each number.
- `=REDUCE(0,B2:B6,LAMBDA(a,x,a+x))` gives the final sum. Replace REDUCE with SCAN to see each running sum.
- `=BYROW(B2:D6,SUM)` totals each row. `=BYCOL(B2:D6,AVERAGE)` averages each column.
- `=MAKEARRAY(3,4,LAMBDA(i,j,i*j))` makes a multiplication table.

## Summarize rows

With cities in A, sales in B and months in C, enter `=GROUPBY(A2:A20,B2:B20,SUM,0,0)` for sales by city. The two zeros mean no headings in the data and no grand total. Use COUNT to count numbers or AVERAGE for the mean.

Use `=PIVOTBY(A2:A20,C2:C20,B2:B20,SUM)` for one column per month. Format `=PERCENTOF(B2,B2:B20)` as a percentage to see the first sale’s share.

## Look values up

- `=XLOOKUP("Fig",A2:A20,C2:C20)`: finds Fig in column A and gives the value beside it in column C. It works across a row too.
- `=VLOOKUP("Fig",A2:C20,3,FALSE)`: the same, with the number of the column. `=HLOOKUP("March",A1:M5,3,FALSE)` looks in the first row and goes down to the third.
- `=LOOKUP(75,A2:A9,B2:B9)`: the last step that is not above 75, for example in a table of grades. Column A has to go from small to large.
- `=LOOKUP(2,1/(A2:A99<>""),A2:A99)`: the last cell of a list that is not blank.
- `=INDIRECT("'"&A1&"'!B2")`: cell B2 of the sheet whose name is in A1. Sheet names in Arabic work too.
- `=SUM(OFFSET(B1,1,0,COUNT(B:B)))`: a total that grows with the list in column B.

A formula such as `=[1]Data!B2*A1` uses the value stored for B2 in the first linked workbook’s cache. Changing A1 recalculates the result without opening another file. If a value is missing or the reference is unsupported, Jadawel keeps the saved result or shows `#UNKNOWN!` when there is none.

Press <kbd>Ctrl+Shift+K</kbd> and choose **Linked workbooks** to see the numbered files. Use <kbd>Page Up</kbd> and <kbd>Page Down</kbd> to read the list or <kbd>Esc</kbd> to close it. To refresh existing cached cells, type the number, a space and the full path of the source workbook, then press <kbd>Enter</kbd>. Choose a trusted file with matching sheet names. Saving keeps the original link destination, even when you refresh from a local copy.

Some functions say something about a cell. `=ISFORMULA(A1)` tells you whether A1 has a formula, `=FORMULATEXT(A1)` shows that formula, and `=SHEETS()` counts the sheets. `INFO`, and `CELL` with a word such as `"filename"`, depend on the computer that Excel runs on. Jadawel keeps the result of the file for them, or shows `#UNKNOWN!` if there is none.

## Add up several sheets

`=SUM(Jan:Mar!B2)` adds up cell B2 of `Jan`, of `Mar` and of every sheet between them in the list. Ranges work too: `=SUM(Jan:Mar!B2:B20)`.

- Put names with spaces or signs in quotes, both of them together: `=SUM('Jan 2026:Mar 2026'!B2)`. Arabic names work too.
- You can use `SUM`, `AVERAGE`, `COUNT`, `COUNTA`, `MAX`, `MIN` and `PRODUCT` this way, and also `AVERAGEA`, `MAXA`, `MINA`, `STDEV`, `STDEVA`, `STDEVP`, `STDEVPA`, `VAR`, `VARA`, `VARP` and `VARPA`.
- A hidden sheet between the two counts as well.
- A sheet that you add at the end of the list counts once you move it between the two. A copy of one of the sheets counts at once if it is between them.
- If you rename the first or the last sheet, the formula gets the new name. If you delete it, or move it past the other one, the next sheet takes its place.

With another function, or a sheet name that does not exist, the cell shows `#UNKNOWN!`, or keeps the result that Excel saved in the file. The same goes for some of the formulas when many of them add up very long columns.

## Totals with conditions

These functions only use the rows where every condition is true. You can give up to 127 conditions.

- `=SUMIFS(C:C,A:A,"Fig",B:B,"Riyadh")`: adds up column C where A says Fig and B says Riyadh.
- `=COUNTIFS(A:A,"Fig",C:C,">10")`: how many such rows there are.
- `=AVERAGEIFS(C:C,A:A,"Fig")`: their average.
- `=MAXIFS(C:C,A:A,"Fig")` and `=MINIFS(C:C,A:A,"Fig")`: the largest and the smallest number.

A condition can be:

- a text. Capital and small letters are the same. `*` stands for any letters and `?` for one letter: `"Fi*"`.
- a comparison: `">=10"`, `"<>Fig"`, or with a cell: `">"&E1`.
- a date, year first: `">=2026-12-01"`. Or use `">="&DATE(2026,12,1)`.
- `"="` for blank cells and `"<>"` for cells that are not blank.

All ranges have to be the same size. Otherwise the formula shows `#VALUE!`.

## Filter records with database functions

Put **City** and **Amount** in A1 and B1 and five records below. Copy the headings to D1 and E1. Type `Riyadh` in D2 and `>=100` in E2. Type `=DSUM(A1:B6,"Amount",D1:E2)` in a free cell and press <kbd>Enter</kbd>. This adds amounts of at least 100 for Riyadh. You can use `2` instead of `"Amount"` for the second column.

- Conditions on one row must all hold. To include Cairo at any amount, put `Cairo` in D3, leave E3 empty and use `D1:E3`. A blank criteria row includes all records.
- Repeat a heading for two limits. Use `>`, `>=`, `<`, `<=`, `<>` or `=`. Text matches the start of a value. Type `="=Riyadh"` for an exact match. Use `?` for one character, `*` for any number and `~` to escape a wildcard.
- For a formula, leave G1 blank, enter `=B2>$H$1` in G2 and use `G1:G2` as criteria. B2 advances with each record and H1 stays fixed.

`DCOUNT` counts numbers and `DCOUNTA` counts nonempty values. Omit the middle argument to count records. `DGET` returns one value, `#VALUE!` for no match or `#NUM!` for several. Use `DAVERAGE`, `DMIN`, `DMAX` and `DPRODUCT` for average, minimum, maximum and product. For standard deviation and variance use `DSTDEV` and `DVAR` for a sample or `DSTDEVP` and `DVARP` for a population. Too few numbers for these statistics or the average give `#DIV/0!`.

## Ranks, averages and trends

- `=LARGE(B2:B20,3)`: the third largest number. `=SMALL(B2:B20,3)` gives the third smallest.
- `=RANK.EQ(B2,B$2:B$20)`: the place of B2 in the list, the largest number first. Add `,1` for the smallest first. Equal numbers get the same place. With `RANK.AVG` they share the average of their places.
- `=STDEV.S(B2:B20)`: how far the numbers are spread around their average, for a sample. Use `STDEV.P` when the list has everything. `VAR.S` and `VAR.P` give the variance.
- `=PERCENTILE.INC(B2:B20,0.9)`: the number that 90% of the list does not go above. `=QUARTILE.INC(B2:B20,1)` does this for a quarter, and `=PERCENTRANK.INC(B2:B20,B2)` tells how high B2 is in the list, from 0 to 1.
- `=MODE.SNGL(B2:B20)`: the number that is there most often. When numbers tie, `MODE.SNGL` returns the first one in the list. `MODE.MULT` lists them in order of first appearance.
- `=FREQUENCY(B2:B20,D2:D5)`: how many numbers there are up to each limit in D2:D5. One more cell counts those above the last limit.
- `=TRIMMEAN(B2:B20,0.2)`: the average without the highest and lowest 10%.
- `=CORREL(A2:A20,B2:B20)`: how closely two lists go together, from -1 to 1. `SLOPE`, `INTERCEPT` and `RSQ` describe the straight line through them.
- `=FORECAST.LINEAR(13,B2:B13,A2:A13)`: the value of that line at 13. `=TREND(B2:B13,A2:A13,A14:A16)` gives several at once.

There are also `AVERAGEA`, `MAXA`, `MINA`, `AVEDEV`, `DEVSQ`, `GEOMEAN`, `HARMEAN`, `COVARIANCE.S`, `COVARIANCE.P`, `PERCENTILE.EXC`, `QUARTILE.EXC` and `PERCENTRANK.EXC`. Older names such as `RANK`, `STDEV`, `STDEVP`, `PERCENTILE`, `QUARTILE`, `MODE` and `FORECAST` work too.

For probabilities, type `=NORM.S.DIST(1.96,TRUE)` and press <kbd>Enter</kbd>. The result is about 0.975. Use `FALSE` for density or, for a discrete distribution such as `BINOM.DIST`, the probability of one count. Use `=NORM.S.INV(0.975)` to go back. The older name `NORMSDIST` always gives a cumulative probability.

- Compare two independent samples with `=T.TEST(A2:A11,B2:B11,2,3)`. The last two numbers select two tails and unequal variances. Use type 1 for paired observations or 2 for equal variances. Other tests include `Z.TEST`, `F.TEST` and `CHISQ.TEST`.
- Leave room for `=LINEST(B2:B13,A2:A13,TRUE,TRUE)`. The slope and intercept come first, then four rows of statistics. Use `LOGEST` or `GROWTH` for exponential growth with positive values.
- With equally spaced times in A and values in B, try `=FORECAST.ETS(A14,B2:B13,A2:A13,0)`. Use 0 for no seasonality, 1 for automatic detection or the number of steps in a cycle. `FORECAST.ETS.SEASONALITY` estimates that length, `FORECAST.ETS.CONFINT` gives the margin on each side and `FORECAST.ETS.STAT` reports model statistics. Fitted values and intervals can differ from Excel.

Use the arrow keys and <kbd>Tab</kbd> to choose a suggested function. As you type, the screen reader announces the current argument.

To forecast sales from both price and advertising spend, put past sales in C2:C13 and the two inputs in A2:B13. Enter the next three pairs in A14:B16 and type `=TREND(C2:C13,A2:B13,A14:B16)` in C14. Leave C15 and C16 empty for the other two forecasts.

## Work with text

- `=TEXTSPLIT(A1," ")`: the words of A1, each in a cell of its own. `=TEXTSPLIT(A1,",",";")` starts a new row at every `;`. For several marks use a list: `{",","-"}`.
- `=TEXTBEFORE(A1,"@")` and `=TEXTAFTER(A1,"@")`: what stands before and after a mark. Add `,2` for the second mark, or `,-1` for the last one.
- `=REPLACE(A1,1,3,"+")`: other letters in the place of the first three. `=SUBSTITUTE(A1,"-","",2)` only replaces the second `-`.
- `=FIND("a",A1)` tells where a letter is. `=SEARCH("a?c",A1)` does not care about capital letters and takes `?` for any letter and `*` for any text.
- `=PROPER(A1)` starts every word with a capital letter. Arabic stays as it is.
- `=TRIM(A1)` removes spaces that are too many, and `=CLEAN(A1)` removes line breaks. For the fixed space of web pages use `=SUBSTITUTE(A1,CHAR(160)," ")`.
- `=VALUE(A1)` turns text into a number. With `=NUMBERVALUE(A1,",",".")` you say which mark is for the decimals and which one for the thousands. Without them, it reads the marks of your computer. `=FIXED(A1,1)` turns a number into text with those marks.
- In a region that writes `1.234,5`, both `=VALUE("1,5")` and `=--"1,5"` give `1,5`. Adding one gives `2,5`. If the region is unknown and the marks matter, Jadawel keeps the file’s result or shows `#UNKNOWN!` if there is none.
- For 1234 and a half in A1, use `=TEXT(A1;"#.##0,0")` to get `1.234,5` in that region. Where the decimal mark is a point and the thousands mark is a comma, use `=TEXT(A1,"#,##0.0")` to get `1,234.5`.
- Ordinary spaces around a number are ignored. A nonbreaking space (U+00A0) or narrow nonbreaking space (U+202F) counts only between groups of thousands when it matches your region’s mark. Elsewhere, including at the ends, the result is uncertain. The `TRIM` function leaves nonbreaking spaces in place.
- `=ARRAYTOTEXT(A1:B3)`: all the cells in one text.
- `=UNICHAR(1580)` and `=UNICODE("ج")` turn the number of a letter into the letter and back.

Three functions look for a pattern, a regular expression:

- `=REGEXTEST(A1,"^[0-9]{5}$")`: `TRUE` if A1 is five digits and nothing else.
- `=REGEXEXTRACT(A1,"[0-9]+")`: the first number in A1. Add `,1` for all of them, each in a cell of its own to the right.
- `=REGEXREPLACE(A1,"([a-z]+) ([a-z]+)","$2, $1",0,1)`: swaps two words. The 1 at the end takes capital and small letters as the same.

Excel has more kinds of patterns than Jadawel, such as `(?=a)`. Two groups at once with `REGEXEXTRACT` do not work either. Other results depend on the computer, such as `CODE("é")`, or on a setting of the workbook, such as how many letters an emoji has. In all of these cases the cell shows `#UNKNOWN!`, or keeps the result that Excel saved. Vowel marks in Arabic count as letters. In a text that has them, or signs such as `²`, Jadawel does not guess what `\w` and `\b` mean. Use a list such as `[a-z]` there.

- `=DOLLAR(1234.567,2)` gives `$1,234.57` with US separators. The dollar sign stays the same when your region changes. Negative amounts use parentheses. For Thai words in baht and satang, use `=BAHTTEXT(42)`.
- `=DBCS("ABC")` gives `ＡＢＣ`. Use `ASC` to go back. Both work with Japanese kana and leave Arabic letters alone.
- `=PHONETIC(A2)` reads the pronunciation guide stored in an Excel cell. Without a guide it returns the original text. It does not guess a pronunciation.
- `=LEFTB("مُدُن",2)` gives `مُ`. For Arabic, `LENB`, `LEFTB`, `RIGHTB`, `MIDB`, `FINDB`, `SEARCHB` and `REPLACEB` count each letter and vowel mark separately. Double-byte counts that depend on the computer's language may give `#UNKNOWN!`.

`TRANSLATE` and `DETECTLANGUAGE` need the internet, so Jadawel leaves them out.

## Dates, times and working days

A date is a number of days. If you see 46379 where you want a date, choose a date in **Number format**.

- `=DATEDIF(A1,TODAY(),"y")`: the age in whole years. `"m"` gives months and `"d"` gives days.
- `=EDATE(A1,3)`: the same day three months later. `=EOMONTH(A1,0)` is the last day of the month.
- `=WEEKDAY(A1)`: the day of the week, 1 for Sunday to 7 for Saturday.
- `=WEEKNUM(A1)`: the number of the week in the year, with weeks that start on Sunday. `=ISOWEEKNUM(A1)` has weeks that start on Monday.
- `=TIME(18,30,0)`, `=HOUR(A1)`, `=MINUTE(A1)` and `=SECOND(A1)` make times and take them apart.
- `=DATEVALUE("2026-12-23")` and `=TIMEVALUE("18:30")` read text.
- `=YEARFRAC(A1,B1)` and `=DAYS360(A1,B1)` count time for interest.

`=NETWORKDAYS(A1,B1)` counts the working days from one date to another, and `=WORKDAY(A1,10)` gives the date ten working days later. For them the weekend is Saturday and Sunday. If yours is another one, use the functions that end in `.INTL`, with a number for the weekend:

| Weekend | Number | Example |
| --- | --- | --- |
| Friday and Saturday | 7 | `=NETWORKDAYS.INTL(A1,B1,7)` |
| Thursday and Friday | 6 | `=WORKDAY.INTL(A1,10,6)` |
| Saturday and Sunday | 1 | `=NETWORKDAYS.INTL(A1,B1,1)` |
| Friday only | 16 | `=NETWORKDAYS.INTL(A1,B1,16)` |
| Sunday only | 11 | `=WORKDAY.INTL(A1,10,11)` |

To leave out holidays too, put their dates in cells and add them at the end: `=NETWORKDAYS.INTL(A1,B1,7,E1:E9)`.

Good to know:

- In text, write the year first, as in `"2026-12-23"`. The order of day and month in `"1/2/2026"` depends on the country, so Jadawel does not guess and shows `#UNKNOWN!`. A result that Excel saved in the file stays.
- As in Excel, day 60 is February 29, 1900, a day that never existed.
- `DATEDIF` with `"md"` can give a wrong or negative number, as it does in Excel. Use the other units.

## When Jadawel cannot work out a formula

Jadawel never shows a number that it is not sure of. The cell says so instead:

- `#UNKNOWN!`: Jadawel cannot say for sure what Excel would show, for example because a text can be a date in one country and not in another.
- `#LIMIT!`: The formula is too large, for example because it reads more than 200,000 filled cells. `SUM`, `COUNT`, `COUNTA`, `AVERAGE`, `MIN` and `MAX` may read all cells of a sheet.
- `#NAME?`: Jadawel does not know a function or a name in the formula. Check the spelling.

Select the cell to read why at the bottom of the grid. The formula stays in the file you save, and Excel works it out when you open the file there. If Excel opens the file in Protected View, the cell shows `#VALUE!` until you click **Enable Editing**. In Jadawel the cell shows the same error again when you reopen the file.

A name can be defined without `$`, as `B2` in place of `$B$2`. It then means another cell for every cell that uses it. A formula with such a name keeps the result of the file, and shows `#UNKNOWN!` when you type it.

### Results that may be out of date

A file from Excel can have a result that Jadawel cannot work out again after you change a number, for example because it does not know a function or because the formula reads another workbook. The result from the file stays, and an orange corner marks the cell. Cells that use this result are marked too. A result that does not depend on anything you changed is still right and gets no mark.

- Point at the cell or select it to read why, and which function is missing. A screen reader says it as well.
- Choose **Show them** under the grid, or run **Results that may be out of date** from the command field, to see all of these cells beside the sheet, each with its reason. Click one to go there, or use the arrow keys and <kbd>Enter</kbd>.
- A long list has pages of 200 cells. The buttons below it, <kbd>Page Up</kbd> and <kbd>Page Down</kbd> turn them.
- The marks are saved with the file, and you see them again when you open it here.
- Excel works them all out when you open the saved file there. Once you save it in Excel, the marks are gone.
- Charts and conditional formatting that use such a result show no sign of it.

A result that Excel saved in the file stays in its cell. It goes when you change something and Jadawel works out a new one.

## Select cells

- Drag across cells.
- Hold <kbd>Shift</kbd> and press an arrow key.
- Hold <kbd>Shift</kbd> and click a cell.

On a right-to-left sheet, the left and right arrow keys follow the columns as they are shown on screen.

## Clear cells

Select the cells and press <kbd>Delete</kbd> or <kbd>Backspace</kbd>. You can also choose **Clear contents** in the **Structure** tab of the sheets pane. The values and formulas go. The formatting stays.

## Undo and redo

- Press <kbd>Ctrl+Z</kbd> to undo.
- Press <kbd>Ctrl+Y</kbd> or <kbd>Ctrl+Shift+Z</kbd> to redo.

Jadawel keeps up to 128 steps or 16 MiB of history, whichever comes first. When the history is full, a line at the bottom of the grid says: “Undo unavailable · History is limited to 128 steps or 16 MiB, whichever comes first.”

## Copy, cut, paste and fill

- <kbd>Ctrl+C</kbd> copies the selected cells, <kbd>Ctrl+X</kbd> cuts them and <kbd>Ctrl+V</kbd> pastes them.
- <kbd>Ctrl+D</kbd> fills the selection down from its first row, with formats, conditional formatting and data validation.

See [Find, replace, copy and paste](07-find-and-copy.md).

## Rules for what may be typed

A rule says what a cell takes: an item of a list, a number, a date, a time, a text of some length, or anything a formula allows. This is called data validation. Jadawel uses the rules that a file has, and you can make your own.

### Pick from a list

A cell with a list has a button beside it when you select it. Click the button, or press <kbd>Alt+↓</kbd> (<kbd>Option+↓</kbd> on a Mac).

- Type to look for an item. Items that begin with your text come first.
- Use <kbd>↑</kbd> and <kbd>↓</kbd> to choose, and <kbd>Enter</kbd> or <kbd>Tab</kbd> to take the item. <kbd>Esc</kbd> closes the list, and the cell stays as it was.
- With the search box empty, press <kbd>Home</kbd> for the first item or <kbd>End</kbd> for the last. Use <kbd>Page Up</kbd> and <kbd>Page Down</kbd> to move eight items at a time.
- If you type a part of an item in the cell and then press <kbd>Alt+↓</kbd>, the list looks for it.

### When a value does not fit

What happens next is up to the rule:

- **Refuse it.** Choose **Edit again** to go back to your text, or **Cancel** to leave the cell as it was. <kbd>Esc</kbd> also cancels.
- **Ask before it stays.** You can also choose **Keep value**.
- **Only tell about it.** The value stays when you press <kbd>Enter</kbd>.

A rule can also show a hint while its cell is selected.

When you paste or fill, Jadawel looks at all the new values first. If a rule refuses one of them, nothing changes, and a message names the first cell. Moving cells with cut and paste, sorting, replacing and AutoSum are not checked. Look for wrong values there with circles.

### Make a rule

1. Select the cells.
2. Choose **Data validation** on the toolbar, or run it from the command field. The rules open in the side pane.
3. Choose **Rule for the selected cells**.
4. Under **Allowed**, choose what the cells take, and fill in the rest.
5. Choose **Apply**.

| Allowed | What the cells take |
| --- | --- |
| **Any value** | Everything. Use it to show only a hint |
| **List** | One of the items. Type them with commas between them, such as `Yes, No`. Put an item that has a comma in quotes, such as `Yes, "No, thanks"`. Quote a label that starts with an equals sign too, as in `"=A1", Other`. Picking it stores the text `=A1`. Or type the cells that have them, such as `=$F$1:$F$9` |
| **Whole number** | Numbers without decimals |
| **Number** | All numbers |
| **Date** | Dates. Type the year first, such as `2026-12-31` |
| **Time** | Times such as `08:30` |
| **Text length** | Texts with as many characters as you say |
| **Formula** | Values for which the formula gives `TRUE`. Write it for the first cell: for the cells A2:A20, `=COUNTIF($A$2:$A$20,A2)=1` takes every value only once |

A limit can also be a formula, such as `=TODAY()`. With **Ignore empty cells**, a cell may stay empty. A formula can have up to 255 characters.

### Change or remove rules

Click a rule in the pane, and use the buttons above the list to edit or delete it. **Clear rules from selected cells** takes only these cells out of the rules. Undo brings them back.

When you copy a cell and paste it in the same window, or fill from it, its rule comes along. Some rules cannot be copied, and a message says so.

### Find values that do not fit

A new rule does not change the values that are there already. Choose **Circle them** in the pane, or run **Circle values that do not fit** from the command field. The pane lists these values. Click one to go to its cell, or run **Next value that does not fit**. The circles are not saved or printed. **Clear circles** takes them away.

### Good to know

- Rules of a kind that Jadawel does not know stay in the file. They refuse nothing here, and you can only delete them.
- If Jadawel cannot work out a rule, it refuses nothing. This also applies while the formula of a rule gives an error, or while the cell with a limit has a text. A value without a circle is therefore not always right.
- With **Ignore empty cells**, a named list that contains an empty cell accepts any value. A list that refers directly to the same range still requires a listed item.
- Inserting or deleting rows or columns can make a rule formula longer than 255 characters. Jadawel warns before saving without the affected rule. Undo the edit or shorten the formula to keep it.
- In a very large sheet, the circles go away with the next change. Choose **Circle them** again.
- A screen reader says that the active cell has a list, reads its hint, and says when its value does not fit.

## A cell cannot be changed

- A read-only workbook shows a line that says why. See [Open and save](02-open-and-save.md).
- A cell can hold up to 32,767 characters.
- You cannot change one cell of an array formula. Select the whole array.
- When a change cannot be made, Jadawel shows a line at the bottom of the grid and changes nothing.

## Checkboxes and linked controls

Select blank cells or cells containing TRUE or FALSE. In the command field choose **Insert checkboxes**. Blank cells start unchecked. Click a box or move to it with the arrow keys and press <kbd>Space</kbd>. Formulas can use the resulting TRUE or FALSE directly. Choose **Remove checkboxes** to keep the values. Undo and redo work for both commands.

On a sheet from Excel, move to the cell where a linked control begins. The screen reader announces its type and state. Click a drop-down or press <kbd>Alt+Down</kbd> to open its searchable list. Choose with the arrow keys and press <kbd>Enter</kbd>. Press <kbd>Space</kbd> to cycle through a drop-down list, select an option, toggle a box or increase a spin button. Use <kbd>Shift+Space</kbd> to go back or decrease the number. The linked cell receives the item number (starting at 1), a number or a Boolean value. Dependent formulas recalculate.

Save as .xlsx or keep .xlsm if the file contains macros. Jadawel never runs scripts or assigned macros. Controls need direct links inside the workbook. Moving cells can cause Excel drawing controls to be omitted on save. Check the save warning.

## Loans, savings and investments

Enter money you receive as positive and money you pay as negative. Match the rate to the payment interval. For a loan of 10,000 at 8% per year over ten months, `=PMT(0.08/12,10,10000)` gives a monthly payment of −1,037.03. The optional payment type is `0` for the end of each period or `1` for the beginning. For a lease paid in advance, use `=PMT(0.08/12,10,10000,0,1)`.

- Use `IPMT` and `PPMT` for interest and principal in one payment. The first payment is number 1. For totals over a range, use `CUMIPMT` and `CUMPRINC` with both period numbers and the payment type.
- Use `PV` for today’s value, `FV` for the final balance, `NPER` for the number of payments and `RATE` for the rate per payment.
- For regular cash flows, add today’s investment separately in `=A2+NPV(0.08,A3:A7)`. Text, blank cells and logical values in the range are skipped. Use `=IRR(A2:A7)` for the return including today’s investment, or `MIRR` for separate financing and reinvestment rates.
- For uneven intervals use `=XNPV(0.08,A2:A7,B2:B7)` or `=XIRR(A2:A7,B2:B7)`. Pair each amount with a date. The first date must be the earliest. These functions count actual days over 365. Include both payments and receipts when finding a return. The initial guess for `RATE`, `IRR` and `XIRR` is 10%. Try another guess if no rate is found.
- Convert annual rates with `EFFECT` and `NOMINAL`. Use `RRI` for the growth rate between two balances, `PDURATION` for the time needed and `FVSCHEDULE` when each period has its own rate.
- For depreciation use `SLN` for equal amounts, `SYD` for the sum of years’ digits, `DB` for a fixed declining rate or `DDB` for an accelerated rate. In `VDB`, the interval starts at 0 for the first period. It switches to straight-line when that gives more depreciation. Set the last argument to `TRUE` to keep the declining balance method.

## Bonds and Treasury bills

Type `=tbillp` and press <kbd>Tab</kbd> to insert `TBILLPRICE(`. The screen reader announces the current argument. Use cell references or `DATE` for dates. For example, `=TBILLPRICE(DATE(2008,3,31),DATE(2008,6,1),0.09)` gives 98.45 per 100 of face value. Use `TBILLYIELD` for the annual yield from a price or `TBILLEQ` for the bond-equivalent yield from a discount rate.

For a coupon bond, enter `=PRICE(DATE(2008,2,15),DATE(2017,11,15),0.0575,0.065,100,2,0)`. The price rounds to 94.63. Settlement comes before maturity. The annual coupon is 5.75%, the annual yield is 6.5%, and the bond repays 100. Use frequency 1 for annual payments, 2 for half-yearly or 4 for quarterly. To find the yield instead, replace `PRICE` with `YIELD` and enter the price in place of 0.065.

The optional basis selects how to count days. Use 0 (default) for US 30/360, 1 for actual/actual, 2 for actual/360, 3 for actual/365 or 4 for European 30/360. The depreciation functions exclude 2. Treasury bills use actual days and take no basis.

- Use `COUPPCD`, `COUPNCD` and `COUPNUM` for payment dates and count. `COUPDAYBS`, `COUPDAYSNC` and `COUPDAYS` give elapsed, remaining and total days. `DURATION` and `MDURATION` measure duration in years.
- Use `ACCRINT` for periodic interest or `ACCRINTM` for interest at maturity. Par defaults to 1,000. For an irregular first or last coupon use `ODDFPRICE`, `ODDFYIELD`, `ODDLPRICE` or `ODDLYIELD`.
- For discounted securities use `DISC`, `PRICEDISC`, `YIELDDISC`, `INTRATE` or `RECEIVED`. For interest paid at maturity use `PRICEMAT` or `YIELDMAT`.
- Convert quotes with `DOLLARDE` and `DOLLARFR`. Use `ISPMT` for equal principal payments, starting with period 0. Use `AMORLINC` or `AMORDEGRC` for straight-line or accelerated depreciation.

## Engineering functions

Type a formula in a cell and press <kbd>Enter</kbd>. Use the Engineering category in the function list to read the arguments and an example.

- `=CONVERT(2,"km","m")` gives 2000. Unit symbols are case-sensitive. Use `cm^2` for square centimetres, `Mibyte` for mebibytes and `F` or `C` for temperatures. Incompatible units give `#N/A`.
- Convert between binary, octal, decimal and hexadecimal with names such as `HEX2DEC` and `DEC2BIN`. `=DEC2BIN(12,5)` gives the text `01100`. Negative results use ten digits in two’s complement. For example, `=BIN2DEC(1111111111)` gives −1.
- `BITAND`, `BITOR` and `BITXOR` compare bits in nonnegative integers below 2^48. `=BITLSHIFT(3,2)` gives 12. A negative shift reverses the direction of either `BITLSHIFT` or `BITRSHIFT`.
- `=IMABS(COMPLEX(3,4))` gives 5. Use the same suffix, `i` or `j`, throughout a calculation. Use `IMSUM` or `IMPRODUCT` for a range, and `IMSIN` or `IMCOSH` for complex trigonometry.
- `BESSELI`, `BESSELJ`, `BESSELK` and `BESSELY` take a value and an order. `ERF` accepts one or two limits. `ERFC` gives the complementary function. The `.PRECISE` forms take one value. `DELTA` tests equality and `GESTEP` tests whether a value reaches a threshold. Both give 1 for yes and 0 for no.

## Audit a formula

Select a cell and press <kbd>Ctrl+Shift+K</kbd> to search for a command.

- **Trace Precedents** outlines the cells and ranges used by the formula. The arrows point towards the formula. **Trace Dependents** points to formulas that use the selection's active cell. A dashed arrow means another sheet. Choose a row with the arrow keys and press <kbd>Enter</kbd> to jump to its address. **Remove Arrows** clears the drawing.
- **Evaluate Formula** shows one calculation at a time. For `=B1+2*3`, read B1, then the product, then the sum. Use <kbd>Enter</kbd> to advance and <kbd>Page Up</kbd> to go back.
- **Error Checking** explains formula errors across sheets. **Circular References** lists formulas that lead back to themselves. Select a row and press <kbd>Enter</kbd> to inspect it.
- **Add Watch** tracks the active cell. Add cells on other sheets and reopen **Watch Window** to compare names, values and formulas as you edit. Press <kbd>Delete</kbd> on a watch to remove it.
- **Show Formulas** switches the current sheet between formulas and results. Press <kbd>Ctrl+Backtick</kbd> (the grave accent key) to switch back.

Watches and arrows last only in this session. Saving an Excel or ODS workbook keeps the Show Formulas setting for each sheet.

## Calculation options

Press <kbd>Ctrl+Shift+K</kbd> and choose **Calculation options**. Select the mode button to cycle through **Automatic**, **Automatic except data tables** and **Manual**, then choose **Apply**. Ordinary formulas update after edits in both automatic modes. What-if data tables update after edits in Automatic mode. Press <kbd>F9</kbd> to refresh them in either of the other modes.

In manual mode, **Calculate** means results may be stale. Press <kbd>Shift+F9</kbd> to update this sheet using cached values from other sheets. Press <kbd>F9</kbd> to update the workbook. On a linked picture, use **Calculate workbook** from the command list because <kbd>F9</kbd> reviews its link.

A circular reference such as `A1 -> B1 -> A1` appears in the status bar and is announced. Correct one of the formulas, or enable **Iterative calculation** for an intentional loop. Calculation stops when no change exceeds **Maximum change** (default `0.001`) or after **Maximum iterations** (default `100`). Reaching the limit does not guarantee convergence.

**Precision as displayed** rounds numbers to the displayed decimal places before dependent formulas use them. Save a copy first. Hidden digits can be lost permanently. XLSX keeps all these options. ODS stores iteration and precision settings.

## Name Manager

Press <kbd>Ctrl+F3</kbd> or choose **Name Manager**. Select **Add**, enter a name such as `Tax_rate` or `نسبة_الضريبة`, and choose the workbook or a worksheet as its scope. Under **Refers To**, enter a constant, a formula, or a range such as `=Sales!$B$2:$B$12`. Add a comment and choose **Save**.

Start with a letter, an underscore or a backslash. Use at most 255 characters and avoid spaces and cell addresses. Names ignore case. A sheet name definition takes precedence over a workbook definition on that sheet.

Use the filter to cycle through all names, errors, workbook names and worksheet names. Select a name with the arrow keys. Press <kbd>Enter</kbd> to edit and again to save. A rename updates the formulas that use the name. Press <kbd>Delete</kbd> in the list to remove a name. Press <kbd>Esc</kbd> to close, then <kbd>Ctrl+Z</kbd> to undo the entire change.

To name several ranges, select the headings and data together. Choose **Create Names from Selection**, mark the edges with headings and choose **Create**. The headings stay outside the ranges. Spaces and punctuation become underscores. If two headings produce the same name, change one heading and try again.

## Insert, delete or clear cells

Select a cell or rectangle. Press <kbd>Ctrl++</kbd> or <kbd>Ctrl+Shift+=</kbd> to insert, or <kbd>Ctrl+-</kbd> to delete. You can also open the structure pane or press <kbd>Ctrl+Shift+K</kbd> and choose **Insert cells** or **Delete cells**.

Use <kbd>Tab</kbd> to choose a direction, **Entire row** or **Entire column**. Press <kbd>Enter</kbd> to apply or <kbd>Esc</kbd> to cancel. Inserting shifts cells down or toward later columns. On a right-to-left sheet, B moves left to C. Deleting pulls cells up or toward earlier columns. A reference to a deleted cell becomes `#REF!`.

If a shift would split a merge, table or array, select the whole block or use entire rows or columns. Unprotect the sheet first and make sure there is room at the edge.

To leave cells in place, press <kbd>Delete</kbd> for **Clear contents**. The command list also offers **Clear formats**, **Clear comments and notes**, **Clear hyperlinks** and **Clear all**. Clearing formats removes conditional formatting too. Clearing all also removes validation. Press <kbd>Ctrl+Z</kbd> to undo the selection in one step.

## Cell links and comments

Select a cell and press <kbd>Ctrl+K</kbd> or choose **Link** in the inspector. Enter an HTTP or HTTPS web address, an email address such as mailto:info@example.org, or a destination such as `Sheet2!A1` or `'ورقة ١'!B3`. Leave the display text blank to keep the current value, or enter text to replace it. Choose **Save**.

To follow a link, press <kbd>Ctrl+K</kbd> and choose **Open**. A workbook reference takes you directly to the cell. Review the address before confirming an external link. Choose **Remove** to keep the cell value and delete the link.

Press <kbd>Shift+F2</kbd> or choose **Comment**. Write or edit the note and press <kbd>Ctrl+Enter</kbd> to save. A red corner marks the cell. Select it to read the note.

### Reply to a comment

To answer a note, press <kbd>Shift+F2</kbd> and choose **Reply**. The note becomes a conversation. On a cell that has a conversation already, <kbd>Shift+F2</kbd> opens it right away.

1. Check **Your name**. It appears beside your replies.
2. Write under **Reply** and press <kbd>Ctrl+Enter</kbd> or choose **Send reply**.
3. Use the buttons beside a message to change its text or to delete a reply. The other messages stay.
4. When the question is settled, choose **Mark as resolved**. **Reopen** takes it back.

To mention somebody, choose **Mention** under the text, select the person and choose **Add the name**. The list has everybody who wrote in this workbook. Two people with the same name both appear, and each mention stays with the right one. Jadawel does not send a message to the person.

**Delete conversation** removes the first message and every reply.

Use <kbd>Tab</kbd> to move between controls and <kbd>Esc</kbd> to cancel. Press <kbd>Ctrl+Z</kbd> to undo or <kbd>Ctrl+Y</kbd> to redo. Save as XLSX to retain threaded replies and mentions or ODS for plain notes.
