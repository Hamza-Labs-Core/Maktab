# Enter and edit data

## Type in a cell

1. Click a cell.
2. Start typing. The text appears in the cell.
3. Press <kbd>Enter</kbd>.

Pressing <kbd>Enter</kbd> moves down one row. Pressing <kbd>Tab</kbd> moves to the next column. Hold <kbd>Shift</kbd> to go the other way.

To leave a cell without keeping what you typed, press <kbd>Esc</kbd>. <kbd>Ctrl+Z</kbd> does the same: it drops everything you typed since you opened the cell.

## Edit a cell

- Double-click the cell, or select it and press <kbd>F2</kbd>. Change the text, then press <kbd>Enter</kbd>.
- Click in the formula bar. Change the text, then press <kbd>Enter</kbd>.
- Click another cell. What you typed is kept.

## What the text becomes

- A number such as `42` or `3.5` becomes a number.
- `TRUE` or `FALSE` becomes a true or false value.
- Text that starts with `=` becomes a formula, for example `=A1*3`.
- A formula can use whole columns and rows: `=SUM(A:A)` adds up column A, and `=SUM(4:4)` row 4. Only the cells that are filled are read.
- Whole columns also work with a condition: `=SUM((A:A="Fig")*B:B)` adds up column B where column A says Fig. Outside a function they mean one cell: `=A:A*2` doubles the cell of column A in the same row.
- Text that starts with `'` stays text, for example `'00123`. The apostrophe is not shown in the cell.
- In a cell with the **Text** number format, everything you type stays text, formulas too. A formula that is already there can still be edited.
- A number with a leading zero, such as `00123`, stays text.
- Anything else stays text.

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

## Look values up

- `=XLOOKUP("Fig",A2:A20,C2:C20)`: finds Fig in column A and gives the value beside it in column C. It works across a row too.
- `=VLOOKUP("Fig",A2:C20,3,FALSE)`: the same, with the number of the column. `=HLOOKUP("March",A1:M5,3,FALSE)` looks in the first row and goes down to the third.
- `=LOOKUP(75,A2:A9,B2:B9)`: the last step that is not above 75, for example in a table of grades. Column A has to go from small to large.
- `=LOOKUP(2,1/(A2:A99<>""),A2:A99)`: the last cell of a list that is not blank.
- `=INDIRECT("'"&A1&"'!B2")`: cell B2 of the sheet whose name is in A1. Sheet names in Arabic work too.
- `=SUM(OFFSET(B1,1,0,COUNT(B:B)))`: a total that grows with the list in column B.

`INDIRECT` cannot read another workbook. Jadawel then keeps the result of the file, or shows `#UNKNOWN!` if there is none.

Some functions say something about a cell. `=ISFORMULA(A1)` tells you whether A1 has a formula, `=FORMULATEXT(A1)` shows that formula, and `=SHEETS()` counts the sheets. `INFO`, and `CELL` with a word such as `"filename"`, depend on the computer that Excel runs on. Jadawel keeps the result of the file for them, or shows `#UNKNOWN!` if there is none.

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
- `#LIMIT!`: The formula is too large, for example because it reads more than 200,000 filled cells.
- `#NAME?`: Jadawel does not know a function or a name in the formula. Check the spelling.

Select the cell to read why at the bottom of the grid. The formula stays in the file you save, and Excel works it out when you open the file there. If Excel opens the file in Protected View, the cell shows `#VALUE!` until you click **Enable Editing**. In Jadawel the cell shows the same error again when you reopen the file.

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
- <kbd>Ctrl+D</kbd> fills the selection down from its first row.

See [Find, replace, copy and paste](07-find-and-copy.md).

## A cell cannot be changed

- A read-only workbook shows a line that says why. See [Open and save](02-open-and-save.md).
- A cell can hold up to 32,767 characters.
- You cannot change one cell of an array formula. Select the whole array.
- When a change cannot be made, Jadawel shows a line at the bottom of the grid and changes nothing.
