# Change properties

Select a shape or a connector. The inspector shows its properties. If nothing is selected, it says: “Select a shape to edit it”.

## Type and label

- **Type** names what is selected, such as **Rectangle**, **Rounded rectangle**, **Ellipse**, **Decision**, **Cylinder**, **Parallelogram**, **Text**, **Group** or **Connector**.
- Under **Shape label**, or **Connector label**, type the text.
- Choose **Label left to right** or **Label right to left** under **Direction** to set the reading direction of the text.
- Some shapes have a second line. Type it under **Subtitle**.

Labels update as you type. If a label is taller than its field, turn the mouse wheel over the field to see the rest.

The boxes of a class diagram from draw.io have lines between the name, the fields and the methods. To change a row, change its text in the label. To add a row, press <kbd>Shift+Enter</kbd> at the end of the row above it. To remove one, delete its text and its line break. The lines stay, and move with the rows.

## Text

Under **Text**, choose how the letters look. It works for one shape or connector, and for all that are selected:

- **Font** opens a list where each name is written in its own font. Fonts that only the file uses come last.
- **Size** takes a number from 1 to 256. Press <kbd>Enter</kbd>.
- **Bold**, **Italic** and **Underline**, or <kbd>Ctrl+B</kbd>, <kbd>Ctrl+I</kbd> and <kbd>Ctrl+U</kbd>.
- **Text left**, **Text center** and **Text right**, and **Text at the top**, **in the middle** and **at the bottom**, place the text in its shape. They are not shown for text that has its own place, such as the name under an icon or the label of a connector.
- A swatch colors the text.

Select words while writing on a shape to change their font, size, color or emphasis. With no words selected, the change applies to the whole label. Where the selected labels differ, the field is empty. With one connector selected, it changes the label you clicked. With several, it changes all their labels.

## Size and position

Under **Geometry**, type a number and press <kbd>Enter</kbd>:

- **X** and **Y** place the shape on the page.
- **W** and **H** set its width and height.
- **Rotation °** turns it. The buttons below it flip the shape, turn it by 90° and move it forward or backward. See [Flip and turn](05-select-copy-and-align.md#flip-and-turn).
- **Lock proportions**, beside **Geometry**, keeps the width and the height in step whenever the size changes. It is on for new pictures and works for several shapes at once.

When several shapes are selected, **X** and **Y** move them together, and **W** and **H** only show the size.

A group turns by 90° with the buttons, not by any angle. The field says: “Ungroup shapes to rotate them.” An official logo always stays upright.

## Colors

- **Outline** takes a color as six hex digits, such as `1F4E79`.
- Under **Fill**, choose a swatch for the inside of the shape. A text box has no fill or line.
- Under **Text**, choose a swatch for the text.
- Under **Stroke**, choose a swatch for the line, and type a **Width**.

The swatches are **Black**, **Gray**, **Blue**, **Purple**, **Green**, **Orange**, **White** and **No fill**.

## Colour and opacity

Select one shape or connector and open **Colour and opacity** under **Style**. Choose **Fill**, **Stroke** or **Line**, **Text**, or **Gradient end**. A text box offers text only. Choose a fill before setting the end of a gradient.

Type #1769AB or 23, 105, 171, or adjust the red, green and blue sliders. Each channel accepts 0 to 255. The swatch previews the colour. Choose **Apply colour** or press <kbd>Enter</kbd>. The last four colours used in this window are available under **Recent colours**.

The WCAG ratio compares the text with the selected fill or gradient endpoint. Aim for at least 4.5 to 1 for ordinary text. Check the rest of a gradient by eye.

**Canvas opacity** affects both fill and stroke. Each part also has its own slider. With the canvas at 50% and the fill at 40%, the fill appears at 20%. Text opacity is independent. Both ends of a gradient share fill opacity.

Use <kbd>Tab</kbd> to reach a slider and the left and right arrow keys to adjust it. Set 0% to hide the paint or 100% for full strength. Release the slider to finish the change. Press <kbd>Ctrl+Z</kbd> to undo it or <kbd>Ctrl+Y</kbd> to redo it. Unlock a locked shape or layer before editing.

## Rounded corners

A rounded rectangle has **Corner radius**. Type a number and press <kbd>Enter</kbd>.

## Styles

The style is the whole look: colors, line, letters, shadow and arrowheads. The buttons are under **Style**, at the end of the inspector.

- **Copy style** (<kbd>Ctrl+Shift+C</kbd>) takes the style of the selected shape or connector. What is on the clipboard stays there.
- **Paste style** (<kbd>Ctrl+Shift+V</kbd>) gives it to everything that is selected. You can paste it as often as you like, also after you open another drawing and in other Rosoom windows. A new window offers a style for one day. The style you copied last counts, in whichever window that was.
- **Format painter** (<kbd>Ctrl+Shift+P</kbd>), the brush beside the word **Style**, gives the style of the selection to what you click next. Click the brush for one shape or connector. Double-click it to go on until you press <kbd>Esc</kbd>. While it is on, a brush follows the pointer. It changes exactly the shape, connector, table cell or lane you click, also inside a group. For a whole group, select the group and paste the style.
- **Clear formatting** makes the selection look like new shapes and connectors, also inside the labels.
- **Set as default style** (<kbd>Ctrl+Shift+D</kbd>) gives the style to the shapes or connectors you add next. Shapes, text boxes and connectors each have their own. It holds until you open another drawing or close the window.
- **Clear default style** (<kbd>Ctrl+Shift+R</kbd>) goes back to the look of Rosoom.

Text, the formatting of single words in it, its direction, the kind of shape and the way a connector runs stay as they are. Between a shape and a connector go the letters, the color, the width and the dash of the line. Text boxes, pictures and icons take only the letters from a shape. Locked shapes do not change, and Rosoom tells you. If the style of a shape would become too long, that shape stays as it was and Rosoom tells you.

**Copy style** and **Paste style** are also in the menu of the right mouse button.

With the keys, press <kbd>Ctrl+Shift+P</kbd> once for one shape, or twice to go on. Select a shape or connector with <kbd>Tab</kbd> and press <kbd>Enter</kbd> to give it the style. <kbd>Esc</kbd> stops.

### Edit a style as text

If you know draw.io, press <kbd>Ctrl+E</kbd> or choose **Edit style** to change the style of one shape or connector as text, such as `rounded=1;fillColor=#FFCCCC;`. Press <kbd>Ctrl+Enter</kbd> or **Apply** to use it. If a part is wrong, Rosoom names it and changes nothing. A part Rosoom does not know stays in the file for draw.io.

Pictures, icons and groups have no style to edit as text.

## Quick styles and effects

Select one shape or connector. Under **Style**, choose **Ocean**, **Leaf** or **Pencil**. To use the keyboard, press <kbd>Ctrl+K</kbd>, search for **Quick styles** and press <kbd>Enter</kbd>. Move between presets with <kbd>Tab</kbd> and press <kbd>Enter</kbd> to apply one. Press <kbd>Ctrl+Z</kbd> once to undo the entire preset.

For a shape, choose a fill first. Turn on **Gradient**, choose the second color and select the direction toward that color. Choose **Gradient** again to return to a solid fill. **Glass** adds a highlight. Use **Solid**, **Dashed** or **Dotted** for the border. For a connector use **Line pattern**.

Use **Shadow** and **Rounded** independently. Choose a small or large arc for rectangle corners or connector bends. **Sketch** changes the strokes. Choose **Fine** or **Rough** and add **Hachure** to shade a shape with diagonal lines. Arabic letters keep their normal joining. To specify a different color, arc size or dash pattern, choose **Edit style** and change gradientColor, arcSize or dashPattern. Save as draw.io to keep the effects editable.

## Descriptions and screen readers

Select a shape, press <kbd>Ctrl+M</kbd>, choose **Description** and describe what the shape means. For example, “Rejects orders without a delivery address.” Choose **Page** then **Description** to explain the whole page. Press <kbd>Ctrl+Enter</kbd> to apply both. In draw.io these are custom fields named `description`. Clear a value to remove its description.

Press <kbd>Shift+F9</kbd> to **Read diagram and check accessibility**. Each page lists visible shapes in rows, then connections with their source and destination. Arabic starts each row on the right. Use Up and Down to hear each item, <kbd>Enter</kbd> to go to it or <kbd>Escape</kbd> to close. Type **Missing description**, **Weak contrast** or **Small text** to filter the list.

The check flags missing page and shape descriptions, labels below 12 px and contrast below 4.5 to 1 (3 to 1 at 24 px and above). It uses the main label style and solid fill, assuming white behind transparent pages. Check pictures, gradients and mixed formatting by eye too.

SVG keeps separate descriptions. PNG stores a combined description in image metadata and PDF includes it as figure alternative text. Some viewers ignore these fields. Review descriptions before sharing a file.

## Data

A shape, a connector, the page and the file can each hold data: names with values, such as `owner` and `Sara`. Press <kbd>Ctrl+M</kbd> or choose **Edit data**.

- Choose **Shape**, **Page** or **File** at the top. For a connector the first one is **Connector**, or **Label** when you clicked one of its other labels. It works only with one shape or connector selected.
- **Add entry** adds a row. <kbd>Enter</kbd> goes from the name to its value and on to the next row. <kbd>Shift+Enter</kbd> begins a new line in a value.
- Each delete button gives the row number. For example, **Delete entry 2** removes the second row.
- Press <kbd>Ctrl+Enter</kbd> or **Apply** to use the changes, or <kbd>Esc</kbd> to leave everything as it was.

A name has letters, digits, `_`, `-` and dots, in English or Arabic, without spaces, and begins with a letter. In the data of the file, a name can also have spaces and other signs, but labels cannot show those names. If a name or a value cannot be used, Rosoom tells you which one and changes nothing.

### Copy data to other shapes

1. Select the shape or the connector with the data, and choose **Copy data**.
2. Select one or more shapes and connectors, and choose **Paste data**.

A name that is there already gets the new value, and all other names stay. The text of a label stays too, but one that shows `%owner%` shows the new value.

- A link and a tooltip are data as well, so they are copied with the rest.
- On a group, a table or a pool, the data goes to that one, not to the shapes in it. Select the shapes themselves to reach them.
- Copied data can be pasted in every file you open in the same window, but not in a second Rosoom window.

### Show data in a label

Write a name between `%` signs in the label, such as `%owner%`, and turn on **Show values in the label** in the data of the shape. The label then shows the value. While you write the label, you see the name.

Rosoom looks for the name in the shape first, then in what the shape is in, on the page and in the file. These names always work:

| Name | What it shows |
|---|---|
| `%page%` | The name of the page |
| `%pagenumber%`, `%pagecount%` | The number of the page, and how many there are |
| `%filename%` | The name of the file, once it is saved |
| `%date%`, `%time%`, `%timestamp%` | The date, the time, or both, when the page is drawn |

Rosoom writes the date as year, month and day. draw.io writes it as the language of the computer does.

draw.io shows the same data, and what you do not change stays in the file as it was. Some programs add data whose names have a colon, such as `x:kept`. Rosoom does not show it, and a copy of the shape does not have it.

A locked shape shows its data, but you have to unlock it to change it.

## Several shapes selected

With two or more shapes selected, the inspector shows **N shapes selected**, **Selection position** and **Shared dimensions**. You can set the line color and everything under **Text** for all of them at once, but not the fill.

## When a value is refused

A number that cannot be used shows **Invalid value**. The shape keeps its old value.

## Comments on shapes and pages

Select one shape and press <kbd>F8</kbd> or choose **Comments**. With no selection you start on **Page**. Switch between **Shape** and **Page** to choose where to post. Enter your name and comment. Press <kbd>Ctrl+Enter</kbd> to post or <kbd>Shift+Enter</kbd> for another line. The number beside a shape counts open discussions.

Filter by **All**, **Open** or **Resolved**. Select a message or use **Previous** and **Next**. **Reply** reopens a resolved discussion. **Edit** keeps the original author and UTC creation time. **Resolve** hides the badge when no open discussions remain. **Reopen** brings it back. **Delete thread** removes the first comment and its replies. **Delete reply** removes just that reply. <kbd>Tab</kbd> moves between controls. <kbd>Escape</kbd> closes the window and discards unposted text. Use Undo or Redo after closing.

Names and messages travel with the file. In draw.io they are custom data, visible in Edit data. Rosoom writes the `rosoomCommentsV1` attribute on the shape’s object or the page root object (cell 0). Its JSON is a list of `[resolved, messages]` pairs. Each message is `[name, UTC timestamp, plain text]`, oldest first. Keep this field intact when editing data. The limit is 16 KiB per shape or page, including JSON. In a Visio (.vsdx) drawing, press <kbd>F8</kbd> to read page and shape comments by shape number.

## Links, hints and sub-pages

Select a shape or connector and press <kbd>Ctrl+M</kbd>. Choose **Link address** or **Hint**. Choose the same button again to edit the value, or delete its row to remove it. Press <kbd>Ctrl+Enter</kbd> to apply. Hover over the item or select it with the keyboard to read its hint. Arabic hints start on the right.

Use a web address such as https://example.org, a mail address such as mailto:team@example.org, a document path such as notes/plan.pdf, or a local file URL. Save the drawing first to follow a relative path. For a draw.io page use «data:page/id,review» with its page ID. For a shape on this page use «#step2» with its cell ID.

Press <kbd>Alt+Enter</kbd> on the selection or hold <kbd>Ctrl</kbd> and click the item. In a view-only drawing, click it or use <kbd>Alt+F8</kbd> to move between hints and links. Review the full destination before opening. Press <kbd>Esc</kbd> to cancel. Scripts and executable files are blocked.

Select one or more shapes, press <kbd>Ctrl+K</kbd> and choose **Create sub-page**. Rosoom copies the selection and its internal connectors to a new page. The first selected shape links there, replacing its previous link. **Back to parent page** returns to the original page. Press <kbd>Ctrl+Z</kbd> once to undo the whole operation.

## Moving connectors and step-by-step playback

Select one or more connectors and choose **Flow animation** in the inspector, or press <kbd>Ctrl+K</kbd> and run **Connector flow animation**. Rosoom sets `flowAnimation=1` on the connector style so draw.io opens the same animated flow. On screen, the dashes move smoothly along the connector direction and stop automatically when your operating system requests reduced motion. Exporting to `.svg` embeds a CSS dash animation that also honors reduced motion, and exporting to `.gif` writes a looping multi-frame animation.

To present a diagram one step after another:

1. Select a shape or connector and use `+`, `−` and `×` beside **Step** in the inspector to assign or clear its step number, or run **Number steps in reading order** from <kbd>Ctrl+K</kbd>. Rosoom stores both `step` and `stepN` tags on the cell object so steps round-trip cleanly with draw.io. When a page has no explicit step numbers, Rosoom uses multiple visible layers or automatic row-by-row reading order.
2. Press <kbd>F5</kbd> (outside mind map mode), or run **Step-by-step playback** from <kbd>Ctrl+K</kbd>.
3. Step forward and back with **Next** and **Previous**, or with the arrow keys. In left-to-right diagrams <kbd>→</kbd> advances and <kbd>←</kbd> goes back; in Arabic right-to-left diagrams <kbd>←</kbd> advances from right to left and <kbd>→</kbd> goes back. <kbd>Space</kbd>, <kbd>↓</kbd> and <kbd>Page Down</kbd> also advance, <kbd>Backspace</kbd>, <kbd>↑</kbd> and <kbd>Page Up</kbd> go back, <kbd>Home</kbd> and <kbd>End</kbd> jump to the first or last step, and **LTR** / **RTL** flips the reading order.
4. Press <kbd>Esc</kbd> or <kbd>F5</kbd> to return to the full page.

## Data from a sheet, data graphics and reports

Press <kbd>Ctrl+Shift+M</kbd>, or run **Data from a sheet and reports** from <kbd>Ctrl+K</kbd>, to link rows from a local `.xlsx` or `.csv` spreadsheet to shapes on the current page.

1. Enter the **Shape key** property (such as `label` or `host`) and the **Sheet column** that holds matching keys. Turn on **Show legend on page** if you want an automatic legend card on the drawing.
2. Optional: build one or more **Data graphic rules** before or after linking. Pick a column, a condition (**Equals**, **Not equals**, **Contains**, **At least**, **Below**, **Between** or **Not empty**) and a visual effect:
- **Colour** sets the shape fill and stroke colours when the rule matches.
- **Shape text** formats the shape label from placeholders such as `%label% - %status%`.
- **Data bar** draws a proportional bar along the bottom of the shape between your minimum and maximum values. In Arabic and right-to-left diagrams, the bar anchors on the right and grows from right to left.
- **Status icon** places a check, warning, error or info badge on the corner of the shape.
3. Choose **Choose sheet and link…** and pick a `.csv` or `.xlsx` file. Rosoom writes every matched column onto the shape as standard draw.io object data (and Visio shape properties when saved as `.vsdx`), applies your rules and updates the legend with match counts.

Rosoom never stores your local spreadsheet path in the diagram file and never reads the file in the background. When the spreadsheet changes on disk, nothing changes in your diagram until you explicitly choose **Refresh from sheet** (or run **Refresh linked sheet data** from <kbd>Ctrl+K</kbd>).

Choose **Export CSV…** or **Export XLSX…** to save a Shape Data Report of the shapes on the page and all their properties, with UTF-8 or Excel columns in English or Arabic.

## Live data from a web address

A live data link fills shapes from a table at an `https://` address, such as a published sheet, an OData feed or a SharePoint list, and can read it again while the diagram is open.

1. Press <kbd>Ctrl+K</kbd> and run **Live data link**, or choose it in the window of sheet data.
2. Enter the address. If the server asks for a sign-in, write it in **Sign-in header** as `Name: value` or as a token alone.
3. Leave **Format** on **Automatic**, or choose CSV, TSV, XLSX, JSON, OData or SharePoint list.
4. Enter the **Key column** of the table and the **Shape property** that has the same values, such as `label`.
5. Optional: enter a **Record path** such as `data.items` when the rows are deep inside a JSON answer, and name the **Columns** that you need.
6. Choose **Refresh now** to see the first rows and which of them match a shape. Nothing changes in the diagram yet.
7. Choose **Add to canvas** to write the values on the shapes. Data graphic rules of the page are used as well.

After that, **Refresh now** reads the table again. The window counts the rows that were added or updated and those that match no shape. Each refresh that changes something is one step for <kbd>Ctrl+Z</kbd>.

To refresh without asking, choose a time beside **Repeat refresh**. It is off at first and works only while the diagram is open. Each page has its own link, sign-in and time.

When a refresh fails, the last good table stays on the shapes and the window says why. **Unlink** removes the link and keeps the values. **Replace source** lets you choose an XLSX, CSV, TSV or JSON file on this computer in the place of the address.

The sign-in header is kept in memory for this session only. It is never written to a diagram, and it is sent only to the server that you entered. An address that may contain a key is not saved either, so enter it again after you open the diagram. Addresses on this computer or on a private network are refused. A table can have 4,096 rows, 64 columns and 8 MB.

## Check a diagram against rules

Press <kbd>Ctrl+F9</kbd>, or run **Check diagram rules** from <kbd>Ctrl+K</kbd>, to validate Flowcharts and BPMN diagrams across all pages or on the **Current page only**.

Rosoom checks for:

- **Unconnected connectors** whose source or target end is not attached to a shape.
- **Process steps without entry or without exit** when a step has outgoing flow but no incoming flow, or incoming flow without outgoing flow.
- **Gateways and decisions** that have only one outgoing branch or have two or more conditional branches without labels.
- **Start and end events** where a start shape has incoming connectors or an end shape has outgoing connectors.
- **Unlabelled shapes** on process steps and decisions that have no text.

In a BPMN diagram it also checks for:

- **Sequence flows between pools**, also to a closed pool, which is drawn empty. Use a message flow, which is dashed, to go from one pool to another.
- **Message flows inside one pool.** Use a sequence flow there.
- **Event-based gateways** that lead to anything but a catching event or a receive task, or to a message event and a receive task together. No other sequence flow may lead to those shapes, and the task may have no boundary event.
- **Boundary events** that a sequence flow leads to.
- **Compensation events** with a sequence flow to their task. It needs an association, which is dotted.
- **Empty pools and sub-processes.** A pool that only sends or receives messages may be empty, and so may a sub-process that is drawn closed.

Use <kbd>↑</kbd> and <kbd>↓</kbd> or click any finding to select and pan to the offending shape or connector on the canvas. Press <kbd>Enter</kbd> or choose **Go to item** to close the checker with that item selected ready for editing. Choose **Ignore item** (<kbd>Delete</kbd>) to silence one finding on that cell, **Ignore rule** (<kbd>Shift+Delete</kbd>) to silence that rule on the page, or **Restore ignored** to re-enable ignored page rules. Ignored items are saved cleanly in `.drawio` attributes without affecting draw.io compatibility.
