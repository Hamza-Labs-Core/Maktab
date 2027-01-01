# Start here

Rosoom (رسوم) draws diagrams. It edits diagrams.net (draw.io) files and shows other drawings. Save your work in the file you opened or in a new `.drawio` file, and export pictures as SVG, PNG, JPEG or WebP. Before you edit an important draw.io file, read [What can be lost](02-open-and-save.md#what-can-be-lost).

## Open the app

Start Rosoom from its shortcut. A blank diagram opens, ready to edit. Double-click a `.drawio` file linked to Rosoom to open it.

Rosoom follows the language and the theme of your computer. To choose your own, see [Settings](08-settings-and-themes.md).

## What Rosoom can open

The **Open** dialog offers native and imported diagram files: `.drawio`, `.dio`, `.xml`, `.svg`, `.png`, `.pdf`, `.vsdx`, `.vsdm`, `.vsd`, `.vstx`, `.vstm`, `.vssx`, `.vssm`, `.odg`, `.fodg`, `.otg`, `.html`, `.excalidraw`, `.graphml`, `.gliffy`, `.gon`, `.lucid`, `.rtb`, `.json`, `.mmd`, `.mermaid`, `.dot` and `.gv`.

- Most `.drawio` diagrams open for editing.
- Open a Visio drawing (`.vsdx`, `.vsdm` or legacy binary `.vsd`) to edit pages, layers, shapes, Arabic and English labels, and connectors. Pressing <kbd>Ctrl+S</kbd> on a `.vsdx` or `.vsdm` saves in place, while pressing <kbd>Ctrl+S</kbd> on a `.vsd` opens **Save as** to write a new `.drawio` file and leaves the original `.vsd` unchanged.
- Open a Visio template (`.vstx` or `.vstm`) to start an untitled diagram, or open a Visio stencil (`.vssx` or `.vssm`) to load its masters as a reusable custom shape library in **All shapes**.
- Open an OpenDocument drawing (`.odg` or `.fodg`) to edit its pages, layers, shapes, connectors, styles and bilingual or right-to-left text. <kbd>Ctrl+S</kbd> saves it in its own file, unless Rosoom cannot show a part of it. An `.otg` template starts a new diagram.
- Open a PDF that Rosoom or draw.io saved with its diagram inside to edit all its pages. See [Edit a PDF again](02-open-and-save.md#edit-a-pdf-again).
- Open Mermaid (`.mmd`) and Graphviz (`.dot`) text as a diagram, and save it as text again. See [Open formats](02-open-and-save.md#open-formats).
- Diagrams exported from Excalidraw, GraphML (including yEd), Gliffy, Lucidchart and Miro open offline as editable diagrams that you can save as `.drawio`. See [Import from other diagram tools](02-open-and-save.md#import-from-other-diagram-tools).
- If a `.drawio` file requests plug-ins or scripts, or a Visio file contains VBA macros, Rosoom shows a notice at the top: plug-ins and macros are never executed, and remain untouched in the file when you save. See [Plug-ins, macros and safe automation](02-open-and-save.md#plug-ins-macros-and-safe-automation).
- A drawing that Rosoom can show but not edit, such as an SVG file without a diagram or a `.drawio` file with a shape tied to a connector, opens **view only**. A line at the top says: “View only: this diagram has parts Rosoom cannot edit.” You can zoom, change page and open another file, but you cannot change or save the drawing. See [A file opens view only](11-fix-problems.md#a-file-opens-view-only).

## The window

- **Title bar.** The app button lists the Maktab apps. **File** opens a menu with **New from template**, **Open**, **Save** and **Save as**. After it come the command field, **Help**, **Settings** and the window buttons.
- **Toolbar.** **Select**, **Shape**, **Decision**, **Connector**, **Undo**, **Redo**, **Delete**, **Bring to front**, **Send to back**, **Grid**, **Shapes**, **Inspector**, **Smart guides** and **Export**. In dark, **White page** is there too. The alignment buttons appear when two or more shapes are selected. In a narrow window, some buttons move into **Editing tools**.
- **Library pane.** The shape presets, **All shapes**, **Cloud**, **Pages** and **Layers**.
- **Canvas.** The page on a dotted background.
- **Inspector.** The properties of the selected shape or connector, and **Arrange** and **Diagram theme**.
- **Status bar.** The page number, the count of shapes and connectors, **Check spelling**, **Overview map**, **Shape outline**, **Compare versions**, **Full screen**, the zoom buttons, and **Unsaved changes** or **Saved locally**.

Hold the pointer over a button to see its name.

## Run a command by name

Press <kbd>Ctrl+K</kbd>, or click the command field. Type part of a command. Use the arrow keys and press <kbd>Enter</kbd>, or click the command.

## Next

- [Open and save](02-open-and-save.md)
- [Draw and connect](03-draw-and-connect.md)
- [Keyboard shortcuts](09-keyboard-shortcuts.md)

## Navigate a large diagram

Use the controls beside zoom in the status bar. These view changes leave the file and undo history alone.

- **Overview map** (<kbd>Alt+F7</kbd>, or <kbd>F7</kbd> in a view-only drawing) shows the current page. The blue rectangle follows the visible area. Click a location to center it or drag the rectangle. With the map open, <kbd>Alt+Arrow</kbd> pans by a quarter of the window.
- **Shape outline** (<kbd>F9</kbd>) lists visible shapes by page, layer and container in editable diagrams. Type part of a name to filter the list. Use <kbd>↑</kbd> and <kbd>↓</kbd> or <kbd>Page Up</kbd> and <kbd>Page Down</kbd>, then <kbd>Enter</kbd> to go to the shape. A group can be selected as a unit. Hidden shapes and children of folded containers are omitted. In view-only drawings use <kbd>Ctrl+F</kbd> to find text.
- **Compare versions** (<kbd>Ctrl+Shift+B</kbd>) compares the open diagram against another `.drawio` or `.vsdx` version on disk without changing either file. Colored marks highlight differences on the canvas, and a change list lets you jump to every added, removed, moved, resized or edited shape and connector across pages. See [Compare two versions of a diagram](02-open-and-save.md#compare-two-versions-of-a-diagram).
- **Full screen** (<kbd>F11</kbd>) hides the side panels while keeping the editing tools available. Use the page arrows or <kbd>Page Down</kbd> and <kbd>Page Up</kbd> to present the pages in order. <kbd>Esc</kbd> closes an open search first. Press <kbd>Esc</kbd> or <kbd>F11</kbd> to restore the window and panels.

## Edit and save a Visio drawing

1. Open a `.vsdx`, `.vsd`, `.vstx` or `.vstm` file. Select a shape to resize it or change its label. Drag a connector end to reconnect it. A complex shape may appear as a picture that you can move, resize and relabel. Legacy `.vsd` files decode both Unicode and Arabic Windows-1256 text.
2. Switch pages and edit layers. Backgrounds appear on locked layers. Unlock a layer before editing its shapes.
3. Press <kbd>Ctrl+M</kbd> to edit data and links. The first field uses `visioLabel1` for its name and `visioValue1` for its value. Press <kbd>F8</kbd> for comments.
4. Press <kbd>Ctrl+S</kbd> on a `.vsdx` file to save in place. On a `.vsd` drawing or a `.vstx` or `.vstm` template, pressing <kbd>Ctrl+S</kbd> opens **Save as** to write a new `.drawio` file without modifying the original Visio file. To export a new `.vsdx`, choose **Save as** or **Export a copy** and enter a fresh path ending in `.vsdx`.
5. Visio saves keep masters and untouched formulas, even for shapes shown as pictures. Editing a cell can replace its formula. Check any warning. Use <kbd>Tab</kbd> to move between choices or <kbd>Esc</kbd> to cancel.
