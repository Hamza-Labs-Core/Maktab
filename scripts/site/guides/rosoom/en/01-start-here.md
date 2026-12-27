# Start here

Rosoom (رسوم) draws diagrams. It edits diagrams.net (draw.io) files and shows other drawings. Save your work in the file you opened or in a new `.drawio` file, and export a page as SVG or PNG. Before you edit an important draw.io file, read [What can be lost](02-open-and-save.md#what-can-be-lost).

## Open the app

Start Rosoom from its shortcut. A blank diagram opens, ready to edit. Double-click a `.drawio` file linked to Rosoom to open it.

Rosoom follows the language and the theme of your computer. To choose your own, see [Settings](08-settings-and-themes.md).

## What Rosoom can open

The **Open** dialog offers these files: `.drawio`, `.dio`, `.xml`, `.svg`, `.png`, `.vsdx` and `.odg`.

- Most `.drawio` diagrams open for editing.
- A drawing that Rosoom can show but not edit, such as an SVG file, a Visio drawing or a `.drawio` file with a shape tied to a connector, opens **view only**. A line at the top says: “View only: this diagram has parts Rosoom cannot edit.” You can zoom, change page and open another file, but you cannot change or save the drawing. See [A file opens view only](11-fix-problems.md#a-file-opens-view-only).
- A Visio drawing (`.vsdx`) shows its real shapes with their patterns and shadows, connectors, groups, pictures and text. Colors come from the drawing’s palette, theme or individual shapes. Lines keep their weight, dashes, caps and arrows. Text keeps its position, angle and margins. Words keep their own size, color and style, and each paragraph its own alignment and direction. Press **Ctrl+F** to find text, including saved field values. A screen reader reads the matching labels. Words also keep their font if Rosoom has it, and otherwise show in a similar one. Rosoom never changes the file. If a page has something that Rosoom cannot show, the status bar names it.

## The window

- **Title bar.** The app button lists the Maktab apps. **File** opens a menu with **New from template**, **Open**, **Save** and **Save as**. After it come the command field, **Help**, **Settings** and the window buttons.
- **Toolbar.** **Select**, **Shape**, **Decision**, **Connector**, **Undo**, **Redo**, **Delete**, **Bring to front**, **Send to back**, **Grid**, **Shapes**, **Inspector**, **Smart guides** and **Export**. In dark, **White page** is there too. The alignment buttons appear when two or more shapes are selected. In a narrow window, some buttons move into **Editing tools**.
- **Library pane.** The shape presets, **All shapes**, **Cloud**, **Pages** and **Layers**.
- **Canvas.** The page on a dotted background.
- **Inspector.** The properties of the selected shape or connector, and **Arrange** and **Diagram theme**.
- **Status bar.** The page number, the count of shapes and connectors, the zoom buttons, and **Unsaved changes** or **Saved locally**.

Hold the pointer over a button to see its name.

## Run a command by name

Press <kbd>Ctrl+K</kbd>, or click the command field. Type part of a command. Use the arrow keys and press <kbd>Enter</kbd>, or click the command.

## Next

- [Open and save](02-open-and-save.md)
- [Draw and connect](03-draw-and-connect.md)
- [Keyboard shortcuts](09-keyboard-shortcuts.md)

## Navigate a large diagram

Use the controls beside zoom in the status bar. These view changes leave the file and undo history alone.

- **Overview map** (**F7**) shows the current page. The blue rectangle follows the visible area. Click a location to center it or drag the rectangle. With the map open, **Alt+Arrow** pans by a quarter of the window.
- **Shape outline** (**F9**) lists visible shapes by page, layer and container in editable diagrams. Type part of a name to filter the list. Use **↑** and **↓** or **Page Up** and **Page Down**, then **Enter** to go to the shape. A group can be selected as a unit. Hidden shapes and children of folded containers are omitted. In view-only drawings use **Ctrl+F** to find text.
- **Full screen** (**F11**) hides the side panels while keeping the editing tools available. Use the page arrows or **Page Down** and **Page Up** to present the pages in order. **Esc** closes an open search first. Press **Esc** or **F11** to restore the window and panels.
