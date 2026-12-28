# Select, copy and align

## Select shapes

- Click a shape.
- Drag a box around shapes to select them all.
- Hold <kbd>Shift</kbd> and click to add a shape, or to take it out of the selection.
- Press <kbd>Ctrl+A</kbd> for all shapes or <kbd>Ctrl+Shift+E</kbd> for all connectors on the page.
- **Select connected** (<kbd>Ctrl+Shift+J</kbd>) follows connectors in both directions from the selected shapes or lines. It includes the lines and stops at locked or hidden items.
- **Select same kind** (<kbd>Ctrl+Shift+K</kbd>) matches the last selected shape, regardless of its color or label. From a connector it selects all connectors.

Click an empty place to clear the selection.

## Find a shape or a connector

1. Press <kbd>Ctrl+F</kbd>. With nothing selected, the **Find** button is in the inspector too.
2. Write what you remember of the label or the [data](04-change-properties.md#data), such as `Sara` or `rack 4`. Rosoom looks for all the words on every page and shows this page first. Capital letters make no difference.
3. Go through the results with <kbd>↑</kbd> and <kbd>↓</kbd>, and press <kbd>Enter</kbd> or click one. Rosoom goes to its page and selects it.

Press <kbd>Ctrl+F</kbd> again to go on with the same words, or <kbd>Esc</kbd> to close the search.

- Hidden shapes are not found.
- The list shows at most 200 results. Write one more word to find the rest.
- A shape on a locked layer is found, but not selected. Unlock the layer first.
- A locked shape in a group or a table selects that group or table.

In a [view-only drawing](11-fix-problems.md#a-file-opens-view-only), <kbd>Ctrl+F</kbd> or **Find** on the toolbar searches the text on the pages, not the data. A box marks the result until you press <kbd>Esc</kbd>.

## Find and replace

Press <kbd>Ctrl+H</kbd> or choose **Find and replace** in Find. Rosoom searches literal text in shape and connector labels, pool and lane headings and table cells across all pages. Choose **Current page only** to narrow the search. Use **Whole word**, **Match case** or **Match Arabic marks** to refine it. Arabic vowel marks are ignored by default.

Use <kbd>F3</kbd> and <kbd>Shift+F3</kbd> to visit matches. Enter the new text and choose **Replace** for the selected occurrence or **Replace all**. Leave the replacement empty to delete the text. Rosoom reports skipped matches in locked or unsafe labels and counts labels whose formatting was simplified. Press <kbd>Esc</kbd> then <kbd>Ctrl+Z</kbd> to undo the entire operation.

## Move a selection

Drag one of the selected shapes. All of them move together. Hold <kbd>Alt</kbd> while you drag to make a copy.

## Copy, cut and paste

Right-click the canvas to open the menu, or press <kbd>Shift+F10</kbd>.

- **Copy** (<kbd>Ctrl+C</kbd>), **Cut** (<kbd>Ctrl+X</kbd>) and **Paste** (<kbd>Ctrl+V</kbd>).
- **Paste** puts the copy where the pointer last was on the canvas.
- You can paste shapes and their connectors into another page, another window or another drawing.
- You can also paste a picture or text from another program, or picture files that you copied in a folder. Text becomes a text box.

## Other commands in the menu

- **Duplicate** (<kbd>Ctrl+D</kbd>) makes a copy beside the selection.
- **Group** (<kbd>Ctrl+G</kbd>) joins the selected shapes into one group.
- **Ungroup** (<kbd>Ctrl+Shift+G</kbd>) takes a group apart.
- **Select all shapes** (<kbd>Ctrl+A</kbd>).
- **Delete** (<kbd>Delete</kbd>).

## Align shapes

Select two or more shapes. The alignment buttons appear on the toolbar. In a narrow window, choose **Editing tools** to see them.

- **Align left**, **Align center**, **Align right**
- **Align top**, **Align middle**, **Align bottom**

The keys are <kbd>Alt+1</kbd> to <kbd>Alt+6</kbd>, in this order. In the command field, the two center commands are **Center horizontally** and **Center vertically**.

Left and right are those of the page, in English and in Arabic. A turned shape is lined up as you see it.

## Space shapes out evenly

Select three or more shapes. The first and the last stay, and those between them move. The buttons are under **Geometry** in the inspector:

- **Distribute horizontally** (<kbd>Alt+7</kbd>) and **Distribute vertically** (<kbd>Alt+8</kbd>) make the gaps equal.
- **Distribute centers horizontally** (<kbd>Alt+Shift+H</kbd>) and **Distribute centers vertically** (<kbd>Alt+Shift+V</kbd>) make the steps from center to center equal.

## Give shapes the same size

Select two or more shapes. They take the size of the one you selected first:

- **Same width** (<kbd>Alt+9</kbd>), **Same height** (<kbd>Alt+0</kbd>) and **Same size** (<kbd>Alt+Shift+S</kbd>).

A shape with locked proportions keeps them.

## Let the guides help

With **Smart guides** on, a shape you move stops where:

- an edge or its center is level with another shape,
- the gaps in a row or a column are equal. A line with two ends marks each equal gap.

While you resize, a side also stops at the width or height of another shape. Turned shapes are resized without guides.

## Flip and turn

The buttons are under **Geometry** in the inspector:

- **Flip horizontally** (<kbd>Ctrl+Shift+H</kbd>) and **Flip vertically** (<kbd>Ctrl+J</kbd>).
- **Turn left** (<kbd>Ctrl+L</kbd>) and **Turn right** (<kbd>Ctrl+R</kbd>), by 90° each time.

A group flips and turns with everything in it. Labels stay readable. A text box and an official logo cannot be flipped, and an official logo cannot be turned.

## Stack shapes

- **Bring to front** (<kbd>Alt+F</kbd>) puts the selected shapes on top.
- **Send to back** (<kbd>Alt+B</kbd>) puts them behind the others.
- **Bring forward** (<kbd>Alt+Shift+F</kbd>) and **Send backward** (<kbd>Alt+Shift+B</kbd>) move them past the next shape they touch.

Several selected shapes keep their own order.

## Undo and redo

- Press <kbd>Ctrl+Z</kbd> to undo.
- Press <kbd>Ctrl+Y</kbd> or <kbd>Ctrl+Shift+Z</kbd> to redo.

Rosoom keeps the last 128 steps at most, and fewer in a very large diagram. Moving something with an arrow key held down is one step. A pause of more than three seconds starts a new one.

## Lock, hide and fold

The buttons are at the top of the inspector, in the menu of the selection and in the command field.

- **Lock** keeps shapes and connectors as they are. What is in a locked container is locked with it. A locked connector stays even when you delete the shapes at its ends.
- **Hide** takes them off the page and out of exported pictures. They stay in the file. When you hide a lane, the other lanes of the pool close up.
- **Fold** shrinks a container to its title and hides what is in it. Connectors to a shape inside go to the folded container. To bend one of them, unfold the container first.

To change them back:

- Click a locked shape and choose **Unlock**. With the keyboard, press <kbd>Tab</kbd> until you reach it: what is locked comes last. Then press <kbd>Ctrl+Shift+L</kbd>.
- With nothing selected, choose **Unlock all** or **Show hidden shapes**.
- Click the <kbd>+</kbd> sign beside the name of a folded container, or select the container and choose **Unfold**. It gets its size back. The sign is on the screen only, not in prints or exported pictures, and it goes away when you zoom far out. A locked container has it too, but opens only after you unlock it.

A container without **Fold** is marked in the file as one that does not fold. Pools that you drew with Rosoom before version 0.1.53 are, too.

draw.io shows the same shapes locked, hidden or folded, and Rosoom opens them that way from a draw.io file.

## Tags across layers

Select shapes or connectors and open **File** then **Tags**. Type one word such as فريق and press <kbd>Enter</kbd> to assign it. Pick an existing tag to assign or remove it. **Selected** means at least one selected item has that tag.

Choose **Hide** or **Show** to filter the current page across layers. An item stays hidden while any of its tags is hidden. Showing a tag leaves hidden layers and individually hidden items alone. Use **Select shapes** or **Select connectors** for visible editable matches. Press <kbd>Esc</kbd> to close. Undo and Redo apply to assignments and filters. The drawing saves tag names. The filter is a viewing choice.
