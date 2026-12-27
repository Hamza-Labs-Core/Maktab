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
| --- | --- |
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
