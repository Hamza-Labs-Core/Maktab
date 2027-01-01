# Draw and connect

## Add a shape

Click a preset in the library pane: **Rounded**, **Decision**, **Ellipse**, **Rectangle**, **Cylinder**, **Slanted** or **Text**. **Link** starts the connect tool. The shape appears on the page and is selected.

To choose the place yourself, drag the preset onto the canvas:

- The shape shows where it will land, with the guides you see when you move a shape. A lane that will take it is marked.
- Let go to add it, then type to write its label. <kbd>Ctrl+Z</kbd> takes the shape away again.
- To cancel, press <kbd>Esc</kbd> or let go outside the canvas.

Shapes under **All shapes** and icons under **Cloud** can be dragged the same way.

You can also use the toolbar: **Shape** adds a rounded rectangle, and **Decision** adds a diamond.

For more shapes, see [Shape library, cloud icons and templates](06-shapes-cloud-and-templates.md).

## Move and resize

- Drag a shape to move it.
- Drag one of the handles around it to resize it. Hold <kbd>Shift</kbd> before you press to keep its proportions. Pictures keep theirs by themselves, and <kbd>Shift</kbd> frees them.
- Type exact values in the inspector. See [Change properties](04-change-properties.md).

While you drag, colored guides show which edges and centers line up with other shapes. You see the drawing as it will be when you let go. In a very large diagram, a see-through picture of the shape follows the pointer until the drawing catches up.

## Write a label

Double-click the shape, or select it and press <kbd>F2</kbd>, and type. All words are selected at first, so what you type replaces them. Click in the text to put the caret there.

- <kbd>Enter</kbd> starts a new row.
- <kbd>Esc</kbd>, <kbd>Ctrl+Enter</kbd> or a click beside the label ends writing. The words stay.

You can also select the shape and type under **Shape label** in the inspector. The label changes as you type.

### Format some of the words

While you write on the shape, select words with the pointer, with <kbd>Shift</kbd> and the arrow keys, or with a double-click. Then use the **Text** section of the inspector. Font, size, color, **Bold**, **Italic** and **Underline** change only the selected words. Without a selection they change the whole label.

- **Bullets** and **Numbering** work on the rows with the caret or the selected words. Choose the button again to take the marks away. They are off in a label with a table, a picture or a line.
- **Link**, or <kbd>Ctrl+K</kbd>, asks for a web address for the selected words. With the caret in a link you can change or remove it.

The labels of connectors and the cells of a table are formatted as a whole.

### Labels from draw.io

Press <kbd>F2</kbd> on a shape and select just the word to correct. The replacement keeps the font, size, color, bold, italic, underline and link of that word. Other lines and mixed Arabic and English text keep their order. In a table, edit one cell at a time. Rosoom rejects changes that would remove the table. <kbd>Ctrl+Z</kbd> undoes the typing in one step.

A list stays a list:

- <kbd>Enter</kbd>, or <kbd>Shift+Enter</kbd> in the inspector, starts a new row with its own bullet or number. In an empty row it ends the list.
- <kbd>Backspace</kbd> right after a bullet or a number takes the row out of the list.
- <kbd>Delete</kbd> at the end of a row joins the next row to it.

The numbers always follow the order of the rows. A line, a picture or a table in the same label stays.

A draw.io file can fill in parts of a label. Where the label has `%project%`, for example, the page shows the value from the shape, the page or the file. The inspector shows the name itself, and saving keeps it. See [Show data in a label](04-change-properties.md#show-data-in-a-label) for file names, dates and times.

### Check the spelling

A wavy red line marks words that may be misspelled in English and Arabic, including mixed Arabic and English in the same shape or connector label. A word you are still typing gets its line once you move past it. Placeholders such as `%owner%`, web addresses, and mathematical formulas when mathematical typesetting is on are skipped.

- Right-click a marked word on the page to open the spelling card there.
- Press <kbd>F7</kbd>, choose **Check spelling** in the status bar, or run **Check spelling** from the command field (<kbd>Ctrl+K</kbd>) to step through every page of the diagram, including shapes, table cells and connector labels.
- Use <kbd>↑</kbd> and <kbd>↓</kbd> to choose a replacement or action, <kbd>Enter</kbd> to apply it and move to the next word, <kbd>F7</kbd> to pass over a word, and <kbd>Esc</kbd> to close the card.
- **Ignore** skips this place. **Ignore all** skips every matching word while the window stays open.
- **Add to my dictionary** saves names and terms in your shared `Maktab/Dictionary` word list so all Maktab apps recognize them. Words you added in Nosos are recognized too. Right-click an added word and choose **Remove from my dictionary** to take it out again.
- Run **Hide spelling marks** or **Show spelling marks** from the command field (<kbd>Ctrl+K</kbd>) to hide or restore the wavy red lines on the canvas.

Saving writes corrected words as ordinary text in `.drawio` files, keeping existing character formatting in formatted labels and plain text in plain labels.

### Mathematical formulas in labels

Turn on **Mathematical typesetting** for the current page in [Page setup and ruler](07-arrange-and-theme.md#page-setup-and-ruler), or press <kbd>Ctrl+K</kbd> and run **Mathematical typesetting**. Rosoom writes `math="1"` on the page in `.drawio` files, and also respects `math=1;` or `math=0;` in the style of a single shape or connector.

When mathematical typesetting is on, Rosoom draws LaTeX and AsciiMath formulas inside shape and connector labels offline without network requests:

- Write a display LaTeX formula between `$$` and `$$` or between `\[` and `\]`, such as `$$\frac{a + b}{c}$$` or `\[\sum_{i=1}^{n} x_i\]`.
- Write an inline LaTeX formula between `\(` and `\)`, such as `\(\alpha + \beta\)`.
- Write an AsciiMath formula between single grave accents, such as `sqrt(x^2 + y^2)` or `(a + b) / c` enclosed in grave accents.

Fractions, square and nth roots, superscripts, subscripts, sums, products, integrals, limits, Greek letters, matrices, accents and extensible brackets are laid out on screen and in PNG, JPEG, WebP, SVG and PDF exports. Arabic words before and after an inline formula keep their natural right-to-left order.

Double-click a label or press <kbd>F2</kbd> to edit the exact formula source text. Saving a `.drawio` file keeps the original LaTeX or AsciiMath text unchanged. When you select a shape or open <kbd>Shift+F9</kbd>, screen readers announce formulas in spoken English or Arabic.

## Connect two shapes

1. Point at a shape. Its connection points show.
2. Drag from a point to the other shape.
3. Let go on a point or along the border to fix the end there. Drop inside the shape away from the points to let the line choose the best side.

The line stays attached when you move or resize a shape. The shape that the line will attach to is marked while you drag.

- **From the selected shape.** Four arrows show around it when the pointer is close. Drag one to another shape, or click it to add the next shape. See [Add the next shape](03-draw-and-connect.md#add-the-next-shape).
- **On an empty place.** Let go there and a row of shapes shows. Choose one to add it, or press <kbd>Esc</kbd> to leave the end free.
- **A level line.** Hold <kbd>Shift</kbd> while you drag to keep it level, upright or diagonal.
- **With two shapes selected.** Press <kbd>C</kbd> to connect them.

Choose **Connector** on the toolbar, or press <kbd>C</kbd>, to draw with two clicks: one on each shape. Press <kbd>Esc</kbd> to stop.

### With the keyboard

1. Press <kbd>Tab</kbd> or an arrow key until the first shape is selected.
2. Press <kbd>C</kbd>.
3. Choose the other shape with the arrow keys or <kbd>Tab</kbd>.
4. Press <kbd>Enter</kbd>.

### Choose an attachment and reroute lines

Select a connector with <kbd>Tab</kbd>. Press <kbd>Ctrl+K</kbd>, search for **Next connector start point** or **Next connector end point** and press <kbd>Enter</kbd>. Repeat to visit each point and then **Automatic**. The screen reader announces the point number and position.

For an exact position, select the connector and press <kbd>Ctrl+E</kbd>. Add `exitX=1;exitY=0.35;exitDx=0;exitDy=2;exitPerimeter=1;` for the start. This puts it 35% down the right edge with a two-pixel downward offset. Use `entryX`, `entryY`, `entryDx`, `entryDy` and `entryPerimeter` for the end. Use `0` for the perimeter flag to keep the exact point off the outline. Remove the end’s coordinates to restore automatic attachment.

To replace a shape’s snap points, edit the shape style with <kbd>Ctrl+E</kbd> and add `points=[[0,0.25],[1,0.75]];`. Each pair measures from the left and top, from 0 to 1. Press <kbd>Ctrl+Enter</kbd> to apply. Points follow the shape when you flip it horizontally for a right-to-left diagram.

Press <kbd>Ctrl+K</kbd> and choose **Reroute connectors** to replace manual bends on editable right-angled lines across the page. Lines go around shapes and separate where space permits. Locked lines stay put. Undo the whole change with <kbd>Ctrl+Z</kbd> or redo with <kbd>Ctrl+Y</kbd>.

## Add the next shape

Click one of the arrows around the selected shape. A copy of the shape without its words appears on that side, with a connector. It is selected, so you can go on from there. While you point at the arrow, a frame shows where the new shape will go.

- **Another shape.** After the click, a row of shapes shows below the new one. Choose one to use it instead.
- **A shape that is there already.** If it has no connector to the first shape yet, it gets one, and nothing is added.
- **Several from one shape.** Go back to the first shape and click the same arrow again. The new shape goes beside the others.
- **In a frame or a lane.** The new shape stays in it while there is room.
- **From a frame, a lane or a table.** Rosoom does not copy these, because the shapes in them would be missing. Choose a shape from the row instead.
- **From a row of a table.** The arrows are at its two sides. If a row of another table is beside it, the two get a connector. If not, choose a shape.

The new shape takes no [data](04-change-properties.md#data) and no links from the first one. A shape that you copy and paste keeps its data.

Select a shape and press <kbd>Ctrl+Shift+N</kbd> (**Add next shape**) to continue to the right in English or to the left in Arabic. Rosoom saves the shape and connector as ordinary drawing objects.

With the keyboard, press <kbd>Ctrl</kbd> and an arrow key. Add <kbd>Shift</kbd> to choose the shape from the row with <kbd>←</kbd>, <kbd>→</kbd> and <kbd>Enter</kbd>. The shape and its connector are one step to undo.

## Attach, detach and reverse

Click a line to select it. A filled end is attached to a shape. A hollow end is free.

- Drag an end to another shape or point to attach it there, or to an empty place to detach it.
- Beside **Arrowheads**, choose **Reverse** to swap the two ends.

## Bend a line

Click a line to select it. Small handles show where it can be bent.

- **Add a bend.** Drag the line anywhere.
- **Move a bend.** Drag it. It settles in line with the bends beside it. Hold <kbd>Shift</kbd> to keep the line level or upright.
- **Remove a bend.** Double-click it, or click it and press <kbd>Delete</kbd>. A bend that you drag back in line goes away too.
- **Move part of a right-angled line.** Drag that part sideways.

Bends stay where you put them when a shape moves. A right-angled line without bends of yours finds its own way around other shapes. It also keeps a small distance from the borders of lanes, pools and tables that run beside it, as far as there is room.

A curved line goes around the shapes between its two ends as well. Bend it by hand, and it keeps your bends and goes around shapes only between them. A curve from another program keeps its own shape.

In a sequence diagram from draw.io, messages stay level when you move a bar or a lifeline. A message slants only when its two bars no longer share any height. Drag a message up or down to move it. If draw.io's sequence line style is used, a message that is fixed to a point of a bar moves with that bar only.

With the keyboard, press <kbd>Page Down</kbd> or <kbd>Page Up</kbd> to choose a part of the selected line, then move it with the arrow keys.

## Change a connector

Click the line. The inspector shows its properties.

- **Straight**, **Right-angled** and **Curved** choose how the line runs. The next connector you draw runs the same way.
- **Rounded corners** rounds the corners of a line that is not curved.
- **Line jumps** makes the line jump over the lines below it.
- Choose **Line jump** to show an arc, gap, sharp bridge or line at crossings. Choose **None** to remove jumps. **Jump size** accepts 2 to 64.
- Use **Fill start** and **Fill end** for solid or hollow heads. Open heads stay open. The list includes half arrows, double triangles and crow’s feet for database relationships.
- **Start gap** and **End gap** leave space between a line and a shape where the line attaches automatically. Fixed connection points keep their position.
- In **Line type**, choose **Single**, **Double** or **Wide arrow**. **Body width** sets the distance between double lines or the width of the arrow shaft.
- In **Dash pattern**, type alternating lengths of strokes and gaps, for example `1 3` for dots. Clear the field for a solid line. Turn on **Fixed dash lengths** to keep those lengths when you change the pen width.
- **Reset route** removes the bends you made. It also lets a curve that an older version saved with fixed bends find its own way again.
- Under **Arrowheads**, click **Start** or **End** and choose one of 35 heads. The numbers beside them set their size.
- Under **Line**, pick a color and a kind of dash, and type a **Width** and an **Opacity %**.

The next connector you draw looks like the last one you changed, unless you [set a default style](04-change-properties.md#styles).

### Several connectors at once

Hold <kbd>Shift</kbd> and click each line, or drag a box around them. Press <kbd>Ctrl+Shift+E</kbd> to select all connectors on the page. Then change the color, width, dash, opacity, arrowheads or the way they run for all of them in one step. A value that is not the same for all is left empty.

## Labels on a connector

A line can have as many labels as you need.

- **Write.** Select the line and start typing, or press <kbd>Enter</kbd>. Press <kbd>Enter</kbd> again to finish, or <kbd>Esc</kbd> to leave the text as it was.
- **Add another.** Double-click the line where the label should go.
- **Change.** Double-click the label.
- **Move.** Drag the label along the line or away from it. Hold <kbd>Shift</kbd> to keep it on the line. The arrow keys move it one step at a time.
- **Remove.** Click the label and press <kbd>Delete</kbd>.

A label keeps its place along the line when the line changes.

To go back to the **Select** tool, press <kbd>V</kbd>.

## Delete

Select a shape or a line and press <kbd>Delete</kbd>, or choose **Delete** on the toolbar.

## Undo and redo

- Press <kbd>Ctrl+Z</kbd> to undo.
- Press <kbd>Ctrl+Y</kbd> or <kbd>Ctrl+Shift+Z</kbd> to redo.

## A value is refused

When a number cannot be used, Rosoom shows **Invalid value** and the shape stays as it was.

## Draw and change an outline

Press <kbd>Ctrl+K</kbd> (on Mac, <kbd>Cmd+K</kbd>) and search for a command.

- Choose **Draw polyline**, **Draw polygon** or **Draw curve**. Click to place points. For a curve, the inner points pull the line toward them. A polygon needs at least three points and closes automatically. Choose **Finish** or press <kbd>Enter</kbd>.
- Choose **Freehand pen** and drag. Release to keep the stroke. Long strokes use fewer points.
- For keyboard drawing, start at the page center. Move with the arrow keys and press <kbd>Space</kbd> to place the first point. Press it again to add a point after the current one, then move it with the arrows. Hold <kbd>Shift</kbd> for steps of ten. The screen reader announces point numbers and coordinates.
- Select an outline by clicking it or pressing <kbd>Tab</kbd>. Choose **Edit path points**. Click a point or use <kbd>Page Up</kbd> and <kbd>Page Down</kbd>. Drag it or use the arrows. Click elsewhere to insert a point after it, or press <kbd>Space</kbd> for a midpoint. Press <kbd>Delete</kbd> to remove it. Press <kbd>Enter</kbd> to apply the edits together or <kbd>Esc</kbd> to discard them.
- In point editing, **Close outline** joins the ends. **Cut at point** opens a polygon by removing the side just before the point, or splits an open line at an interior point.
- To join two open lines on one layer, select one and <kbd>Shift</kbd>+click the other, or repeat **Select next outline to join** until the second line is selected. Choose **Join outlines**. The nearest ends meet and the first style stays.

Join and cut work on straight segments, including pen strokes. Use plain lines without labels or custom data. Finish before saving. Each finished change takes one undo step. In draw.io these are unfilled lines with editable points.

## Diagram from text

Press <kbd>Ctrl+K</kbd> (<kbd>Cmd+K</kbd> on Mac), search for **Diagram from text** or **SQL**, then press <kbd>Enter</kbd>. Paste a script and choose **Generate** with <kbd>Ctrl+Enter</kbd>. <kbd>Escape</kbd> cancels. Try these two tables in either order.

- `CREATE TABLE customers (id INT PRIMARY KEY);`
- `CREATE TABLE orders (id INT PRIMARY KEY, customer_id INT, FOREIGN KEY (customer_id) REFERENCES customers(id));`

Rosoom also reads inline `REFERENCES`, quoted names and composite keys. Each table becomes a shape with its columns. Connectors point to the referenced tables. Arabic names or an Arabic interface put the first table on the right.

For a Mermaid flowchart, try `flowchart LR; A[Order] -->|pay| B[Receipt]`. Basic `sequenceDiagram` and `classDiagram` statements work too. For PlantUML, put one statement per line between `@startuml` and `@enduml`. Use classes with members and associations, actors and use cases, participant messages, or activities with `start`, `:Action;`, `if`, `else`, `endif` and `stop`.

- `@startuml`
- `participant Shop`
- `participant Warehouse`
- `Shop -> Warehouse: Reserve`
- `Warehouse --> Shop: Confirmed`
- `@enduml`

Generation works offline. Rosoom reads a subset of each language, executes no SQL and loads no includes. Use up to 12 KiB of source, 128 declared shapes and 256 links. Remove secrets before sharing. The draw.io file contains the original text, including comments.

The first generation adds a page. Save as `.drawio`, reopen that page and run **Diagram from text** again to edit the source. **Regenerate** replaces all shapes and manual edits on that page. Moving shapes leaves the text unchanged. Undo and redo restore the page and source together. To keep both versions, run the command from a page without source.

## Insert from Text or Table

Choose **Insert from Text or Table…** above **Arrange**, or press <kbd>Ctrl+K</kbd>, type **CSV** and press <kbd>Enter</kbd>. Use <kbd>Tab</kbd> to move between the format, direction, example, source and buttons. **Example** replaces the field. Processing stays on your device.

In **Mermaid**, try `flowchart RL; A[Order] -->|pay| B[(Ledger)]`. Use TD or TB for downward flow, BT for upward flow, LR for rightward flow and RL for leftward flow. Put a group of new shapes between `subgraph Sales` and `end`. Groups cannot nest. Basic class diagrams and sequence messages work too. Try `sequenceDiagram; actor A; participant B; A->>B: Hello; Note over B: Wait; B-->>A: OK`. Branch and loop headings appear as notes on the lifeline.

For **CSV or table**, paste columns separated by commas, tabs or Markdown pipes. Start with `id,label,manager`, then put `1,Director,` and `2,Designer,1` on separate lines. Each ID must be unique. Leave the root manager blank. For links, use `from,to,label` and rows like `Sales,Shipping,Order`. Arabic headers also work. Quote CSV cells containing commas. Keep each record on one line.

Automatic layout follows vertical flowchart directions and reads Arabic labels for horizontal flow. Choose a horizontal direction to override it. Check the counts or reported line before pressing <kbd>Ctrl+Enter</kbd> to insert a new editable page. <kbd>Escape</kbd> cancels. <kbd>Ctrl+Z</kbd> removes the page and <kbd>Ctrl+Y</kbd> restores it. Save the native shapes as `.drawio` or `.odg`, or export to `.vsdx`. Keep your input separately. The limit is 12 KiB, 128 shapes including groups and notes, and 256 links.
