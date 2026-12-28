# Arrange and diagram theme

Both commands are at the bottom of the inspector, and in the command field.

## Arrange

Select two or more shapes to arrange only those shapes. Select a single group, container or swimlane to arrange its contents in place. With no selection or one ordinary shape, **Arrange** uses the whole page.

Press <kbd>Ctrl+Shift+A</kbd> or choose **Auto layout with layered flow** in the command field to apply it immediately. Flow starts on the right when the diagram or interface is Arabic.

1. Open **Arrange** and use <kbd>↑</kbd> and <kbd>↓</kbd> to preview a layout. Choose **Tree** to center parents over their branches or **Layered flow** to group steps into ranks and reduce crossings. Press <kbd>D</kbd> to cycle through left to right, right to left, top to bottom and bottom to top.
2. Try **Circle** for peers, **Concentric rings** for levels around a root, **Organic** for a network, **Mind map** for branches or **Compact grid** to pack shapes into rows.
3. Press <kbd>S</kbd> to cycle through 16, 32 and 64 units of spacing. Press <kbd>D</kbd> to change direction. Arabic windows and diagrams start from the right. In **Mind map**, press <kbd>B</kbd> to switch between balanced branches and one direction.
4. Press <kbd>C</kbd> to toggle **Arrange contents**. By default containers move as units. Turn this on to arrange each container separately before placing it. A container can grow to fit.
5. Choose **Apply** or press <kbd>Enter</kbd>. Press <kbd>Esc</kbd> to cancel.

To clear manual bends and recalculate routes without moving shapes, choose **Connectors only**. Select a connector to reset just that route, or select shapes to reset the links between them.

Use **Repeat last layout** or <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Space</kbd> to reuse the last applied settings on the current selection. One undo restores positions and connector bends. Saving writes ordinary draw.io geometry.

## Diagram theme

**Diagram theme** changes the colors of the open page.

1. Choose **Diagram theme**.
2. Choose **Cyan**, **Indigo** or **Emerald**.
3. Choose **Light** or **Dark** for the background. Press <kbd>Space</kbd>, <kbd>←</kbd> or <kbd>→</kbd> to switch.
4. Choose **Apply**, or **Cancel**.

Logos and pictures keep their own colors.

One undo takes the whole change back.

## Organization chart from a list

Put one person per row in the first sheet of an XLSX workbook or a UTF-8 CSV file. Start with `name,title,manager,photo`. For example, use `Maya,Director,,maya.jpg` and `Sam,Designer,Maya,`. Only `name` and `manager` are required. Give each person a unique name. Leave the manager empty at the top and spell each manager’s name exactly as it appears in the list.

1. Keep photos beside the list. Enter a file name such as `maya.jpg` or leave it blank. Rosoom embeds small copies in the drawing.
2. Open **Arrange**. Use the arrow keys to choose **Left to right** or **Right to left**, then choose **Chart from list** or press <kbd>I</kbd>. Pick the list. The chart opens on new pages.
3. To move a branch, select a person and open **Arrange**. Choose **Select team** or press <kbd>T</kbd>. Drag the selection or move it with the arrow keys. It includes the person and all their reports on this page.
4. To update, edit the list and open any page of this chart. In **Arrange**, choose the direction, then **Refresh** or <kbd>R</kbd>. Pick the list again. Confirm to replace all pages of this chart, including manual edits. Undo restores them together.

Add any of these columns to the list.

- `assistant` — Enter `yes` to label assistants and place them first under their manager.
- `hide` — Enter `yes` on a manager’s row to omit everyone below them. Clear it and refresh to show them again.
- `shape` — Choose `rounded`, `rectangle` or `ellipse`.
- `page` — Enter a page name where a branch should start. Reports inherit it. A manager on another page is recorded in shape data without a connecting line.

Save as `.drawio` to keep the data and pictures. The list can contain up to 1,000 people and 64 columns within 8 MiB. Split large branches over pages if they exceed the drawing area.

## Page setup and ruler

Press <kbd>Ctrl+K</kbd> and choose **Page setup and ruler**. The changes apply to the current page.

1. For a landscape A3 sheet, choose **A3**, then **Swap orientation**. You can also choose A4 or Letter, or enter your own width and height.
2. Choose **Units** to cycle through millimetres, centimetres, inches and points. The measurements change units together. Set **Margin on all sides** to show the same inset on each edge.
3. Set **Grid spacing** and enter a grid or page colour such as `#E0F2FE`. Clear the colour for the default. Press <kbd>G</kbd> on the canvas to show the grid and snap to it.
4. Select **Show ruler**. With **Measure from the right**, zero and vertical guides start at the right edge. Horizontal guides start at the top. Enter positions such as `10, 25, 50` in either guide field. Clear the field to remove those guides.
5. For floor plans, set **Floor plan scale (px per m)** or a ratio such as `1:50`, choose **Plan unit** to cycle through `m`, `cm`, `ft` and `in`, and select **Arabic digits (٠–٩)** when dimension lines should display Eastern Arabic digits.
6. Choose **Browse** to embed a local picture behind the drawing at the page size. Use **Remove picture** to clear it. The original path is not saved.
7. Select **Mathematical typesetting** to draw LaTeX and AsciiMath formulas in labels on this page. See [Mathematical formulas in labels](03-draw-and-connect.md#mathematical-formulas-in-labels).
8. Use <kbd>Tab</kbd> to move between controls. Choose **Apply** or press <kbd>Ctrl+Enter</kbd>. Press <kbd>Esc</kbd> to cancel.

**Fit page to drawing** applies the settings and moves the drawing to fit the visible content and margin. Undo restores the previous sheet and drawing together. Rulers, guides and margin lines stay out of exports. Save as `.drawio` to keep the settings. Rosoom stores its guide positions, margin and ruler preferences as extra page attributes.
