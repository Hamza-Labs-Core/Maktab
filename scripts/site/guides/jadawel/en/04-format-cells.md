# Format cells

Select one cell or a range first, or [several areas](03-enter-and-edit.md#select-several-areas). The formatting applies to everything selected.

## Bold, italic, underline and strikethrough

Press <kbd>Ctrl+B</kbd> or <kbd>Ctrl+I</kbd>, or choose **Bold** or **Italic** on the toolbar. The button is highlighted when the selected cell is bold or italic.

Press <kbd>Ctrl+U</kbd> for **Underline** and <kbd>Ctrl+5</kbd> for **Strikethrough**, or choose them in the inspector under **Font & style**.

## Alignment

Choose **Align left**, **Align center** or **Align right** on the toolbar. In the inspector, under **Alignment**, you can also choose **Automatic alignment**.

The second row of buttons places the text in the height of the cell: **Align top**, **Align middle** or **Align bottom**. **Increase indent** and **Decrease indent** move the text away from the edge of the cell and back.

**Wrap text**, the last button of that row, shows a long text on several lines. The row grows and shrinks with its text, unless you gave it a height yourself.

## Format Cells

Press <kbd>Ctrl+1</kbd> or choose **Format Cells** in the command palette or inspector. Use <kbd>Tab</kbd> and <kbd>Shift+Tab</kbd> to move between controls and <kbd>Space</kbd> to select a tab or button. You can change the number format, font, borders and fill together with the alignment. **Apply** saves everything in one undo step. <kbd>Esc</kbd> cancels the changes.

In **Alignment & merge**, choose **Context**, **Left-to-right** or **Right-to-left** for the selected cells. Context uses the text and sheet direction. For an English reference in an Arabic sheet, choose **Left-to-right**. The sheet keeps its direction. With automatic alignment, set **Indent** from 0 to 250 to move the text in from its start edge, the right for Arabic and the left for English.

Enter an angle from −90° to +90°. Positive angles turn counterclockwise and negative angles clockwise. Use +45° or −45° for slanted headings. **Stacked** puts each letter on a separate line. This breaks Arabic joining. The dialog warns you before you apply it. Choose **Up 90°** or **Down 90°** to keep Arabic words connected.

**Shrink to fit** reduces the displayed font size when wrapping is off. To keep the size and use several lines, choose **Wrap text**.

For a selection such as A1:C3, choose how the heading should span the columns.

| Choice | Result |
|---|---|
| Merge & center | One merged cell across all three rows and columns |
| Merge across | Three separate merges, one per row |
| Across | Center across selection using adjacent empty cells, keeping each cell editable |

## Number format

1. Choose **Number format** on the toolbar. The list opens in the inspector.
2. Choose one of:

| Format | Example of what you type | What the cell shows |
| --- | --- | --- |
| General | `1234.5` | `1234.5` |
| Number | `1234.5` | `1,234.50` |
| Currency · SAR | `1234.5` | `1,234.50 SAR` |
| Currency · USD | `1234.5` | `$1,234.50` |
| Percent | `0.25` | `25%` |
| Hijri date | `46071` | `1447-09-01` |
| Gregorian date | `46071` | `2026-02-18` |

The list in the inspector shows the value of the selected cell in each format, before you choose.

For another format, press <kbd>Ctrl+1</kbd> or choose **Custom format…** at the end of the list. Type a format code of Excel, such as `0.000`, or pick one of the examples. The dialog shows the result as you type, and says when the code cannot be used.

Quick buttons on the toolbar: **Hijri date** applies the Hijri date format. **Saudi riyal** applies the Saudi riyal format.

When a cell has a format that is not in the list, the number format box in the inspector shows **Custom**. The format stays as it is.

When a cell shows a date, the formula bar shows the date, for example `2026-02-18`. You can type a new date there in the same form.

The status bar leaves dates out of the **Sum**, **Average**, **Min** and **Max**.

## Font and style

In the inspector, under **Font & style**:

1. Type a font name, or choose the arrow to open the list. Fonts that come with Jadawel are at the top: **Alexandria**, **Noto Naskh Arabic**, **Carlito**, **Caladea**, **Liberation Sans** and **Liberation Mono**. Below them are common fonts of Excel, such as **Calibri**, **Arial** and **Simplified Arabic**.
2. Type a size from 1 to 409, or choose **Smaller text** or **Larger text** to change it by one point. Rows grow with their text.
3. Choose **Bold**, **Italic**, **Underline** or **Strikethrough**.

## Borders

In the inspector, under **Borders**:

1. In the second row, choose the kind of line. The last button is **Border color**.
2. In the first row, choose where the lines go: on all sides, around the selection, inside it, or on one side. The first button removes the lines.

Press <kbd>Ctrl+Shift+7</kbd> for a line around the selection, and <kbd>Ctrl+Shift+-</kbd> to remove its lines.

## Colors

In the inspector:

- Under **Fill**, choose a color for the cell background.
- Under **Ink**, choose a color for the text.

The swatches are **No color**, **Black**, **Blue**, **Green**, **Orange**, **Light blue** and **Light green**. **No color** removes the fill, or returns the text to its automatic color.

For another color, choose **More fill colors** or **More text colors**. In the dialog, pick a color, or type its code, such as `#1D4ED8`.

In the dark theme, text and fills are shown in other shades. The colors stored in the file do not change.

## Copy formatting to other cells

1. Select the cells with the format you want.
2. Choose **Copy formatting** on the toolbar, or press <kbd>Ctrl+Shift+C</kbd>. The cells get a frame, and the status bar says what to do next.
3. Click or drag over the cells that should look the same. With the keyboard, select them and press <kbd>Enter</kbd>.

To format several places, choose **Copy formatting** twice. It stays on until you press <kbd>Esc</kbd> or choose it once more. Any other change to the workbook ends it too.

- The values and formulas of the cells do not change. One <kbd>Ctrl+Z</kbd> takes the format back.
- One cell stands for as many cells as you copied from. A larger selection is filled by repeating the formats.
- The cells also get the rules of conditional formatting, and lose their own.
- Merged cells are merged there too, unless that would hide something. Jadawel tells you when it leaves them.
- To copy the width of columns or the height of rows, select whole columns or rows by their headers before you start.
- It works from one sheet to another, but not in another window.

In a narrow window, **Copy formatting** is in the **Structure** tab of the sheets pane. It is in the command field too.

## With the keyboard

Run **Go to the format pane** from the command field. Press <kbd>Tab</kbd> to move through the pane, and <kbd>Esc</kbd> to go back to the cells. Every format is a command in the command field too.

## Rows that a filter hides

When a filter is on, a format changes only the rows that you see.

## Formatting in an Excel file

Press <kbd>Ctrl+S</kbd> to save the workbook as an Excel file. Changing a value or making text bold keeps the cell’s pattern or gradient, diagonal borders, dash styles, double or accounting underline, and raised or lowered text.

Jadawel also keeps the font, reading direction, rotation, vertical text, indent, shrink to fit, center across selection and distributed alignment. Use the arrow keys to move between cells. A screen reader announces special formatting with the cell address. Some effects can look different in Excel, especially if a font is missing.

## Undo a format

Press <kbd>Ctrl+Z</kbd>. Formatting steps are in the same history as edits.

## Cell styles and workbook themes

Select the cells, press <kbd>Ctrl+Shift+K</kbd>, and choose **Cell styles and workbook themes**. Use the arrow keys to pick **Input**, **Output**, a heading or another style. Choose **Apply style**. Use <kbd>Tab</kbd> and <kbd>Shift+Tab</kbd> to move between controls or <kbd>Esc</kbd> to cancel.

- To reuse a format, select a formatted cell, type a new style name and choose **Create**. Apply it by name wherever you need it.
- To change a custom style throughout the workbook, select a cell with the new formatting, pick the custom style and choose **Update chosen style**. **Delete chosen style** removes its name and leaves existing cells formatted. Use **Undo** or **Redo** to reverse or repeat the change.
- Choose a color palette and a heading, body and Arabic font combination. Check the sample, then choose **Apply workbook theme**. Accent styles and theme-linked colors follow the palette on every sheet. Explicit colors stay fixed.
- Save as XLSX to keep the named styles and theme in Excel. The app’s light or dark appearance is a separate setting.
