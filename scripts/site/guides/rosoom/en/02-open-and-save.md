# Open and save

## New from a template

1. Press <kbd>Ctrl+N</kbd>, or choose **File** > **New from template**. You can also press <kbd>Ctrl+K</kbd> and search for **New from template**. As you move through the cards, a screen reader announces the template name and position.
2. Type to search in English or Arabic. Or choose a group: **All**, **Business**, **Technology** or **Planning**.
3. Each card shows a preview. Choose a card to open it, or move to it with the arrow keys and press <kbd>Enter</kbd>.

The templates include a blank diagram, a three-tier web app, Kubernetes orders, event processing, a hybrid network, a data pipeline, an organization chart, a UML diagram, a database, a swimlane diagram, a flowchart, a message sequence, a mind map, a floor plan and a timeline.

If you have unsaved changes, Rosoom asks whether to save them before it uses the template. The answers are the same as when you [close with unsaved changes](02-open-and-save.md#close-with-unsaved-changes).

## Recent files

Choose **File** > **Recent files**, press <kbd>Ctrl+Shift+O</kbd>, or press <kbd>Ctrl+K</kbd> and search for **Recent files**. Rosoom keeps the list on this computer and shows a preview of the first page when available. Temporary files are skipped.

Use <kbd>Up</kbd> and <kbd>Down</kbd> to select a file, then press <kbd>Enter</kbd> to open it. **Browse** opens the system file picker. Press <kbd>Esc</kbd> to return to your drawing.

Press <kbd>P</kbd> to pin a file at the top or unpin it. Use **Remove** or <kbd>Delete</kbd> to forget one entry, including a file that has moved. **Clear unpinned** or <kbd>Shift+Delete</kbd> keeps your pins. Unpin them first to clear the whole list. These actions leave the diagram files unchanged.

## Open a file

1. Press <kbd>Ctrl+O</kbd>, choose **File** > **Open**, or run **Open file** from the command field.
2. If you have unsaved changes, Rosoom asks whether to save them first. The answers are the same as when you [close with unsaved changes](02-open-and-save.md#close-with-unsaved-changes).
3. Choose the file.

Visio stencils (`.vssx` and `.vssm`) open directly into **All shapes** while keeping your current diagram open. Visio templates (`.vstx` and `.vstm`) and OpenDocument templates (`.otg`) open as an untitled new diagram. Legacy binary Visio files (`.vsd`) open as editable diagrams that save to a new `.drawio` file. Rosoom never runs embedded macros and displays a notice whenever unexecuted macros or omitted parts are present.

If Rosoom cannot read the file, your diagram stays as it was. A message says: “Could not open ‘name’. The current diagram is unchanged.” A file larger than 80 MB is not opened.

## Save

Press <kbd>Ctrl+S</kbd>, or choose **File** > **Save**. Rosoom writes the whole diagram, with all its pages, to the open file, in the format of that file: `.drawio`, `.vsdx`, `.odg`, `.fodg`, `.svg`, `.mmd` or `.dot`. It writes the new version beside the file, checks it, and only then puts it in place of the old one.

A new diagram, a diagram started from a `.vstx`, `.vstm` or `.otg` template, or an imported `.vsd` drawing does not overwrite its source file: pressing <kbd>Ctrl+S</kbd> opens the **Save as** dialog instead. The same goes for an OpenDocument, Mermaid or Graphviz file with parts that Rosoom does not show.

Rosoom asks before it saves in two cases:

- **The file would lose something.** The question names it. See [What can be lost](02-open-and-save.md#what-can-be-lost).
- **Another program changed the file after you opened it.** Replacing the file discards those changes.

**Save a copy** keeps the file and asks for a new name. **Replace anyway** writes over the file. **Cancel** goes back.

If the file cannot be replaced, a message says why. It can be read-only, open in another program or have more than one name on the disk. Save a copy instead.

### After an interrupted save

If the computer stops during a save, Rosoom tells you the next time you open the file. It asks once. **Open it** opens the other version, **Delete it** removes it, and **Keep it** leaves it beside your file.

## Save as

1. Press <kbd>Ctrl+Shift+S</kbd> or <kbd>F12</kbd>, or choose **File** > **Save as**.
2. The dialog shows a path that ends in `diagram.drawio`. Its file name is selected, so you can type another one at once. Keep it if no file has that name.
3. To save in another format, choose it below the path, or type its ending. A line tells you what the format does not keep.
4. Choose **Save**.

To have `.odg` suggested instead of `.drawio`, choose it in [Settings](08-settings-and-themes.md#format-of-new-diagrams).

**Save as** never replaces a file. Rosoom does not save inside its own program folder.

### Open formats

Any program can read and write these formats. Rosoom opens them, saves them in place, and offers them in **Save as** and **Export**.

- **OpenDocument** (`.odg`, `.fodg` and the template `.otg`): the drawing format of LibreOffice Draw and other office programs. The file keeps everything in your diagram for Rosoom. If you change it in another program, Rosoom shows what that program saved. A `.fodg` is the same drawing as plain text.
- **Editable SVG** (`.svg`): **Save as** writes a picture of the current page with the whole diagram inside. Browsers show the picture, and Rosoom and draw.io open the diagram. Drawing programs such as Inkscape find the layers with their names, and the groups.
- **Mermaid** (`.mmd`): text for shapes, groups, labels, colors and connections. It does not say where the shapes are, so they are arranged anew when you open the file. Flowcharts can be saved in place. Sequence and class diagrams open for editing and are saved under a new name.
- **Graphviz** (`.dot` or `.gv`): the same as text, and also where the shapes are.

The first time you save an `.odg` from another program, or a Mermaid or Graphviz text, in its own file, Rosoom asks once. The file is written anew: comments in the text, and parts that only the other program knows, are not kept.

### Convert files from the terminal

Give the app a file and the name of a new one. The ending of the new name is the format:

`rosoom plan.odg plan.mmd`

No window opens, and an existing file is never replaced. The new file can end in `.drawio`, `.odg`, `.otg`, `.fodg`, `.svg`, `.mmd`, `.dot` or `.pdf`. A `.pdf` has all pages, and [the diagram inside](02-open-and-save.md#edit-a-pdf-again). If a page cannot be drawn, no PDF is written.

### What can be lost

Rosoom writes your changes into the draw.io file you opened, and keeps everything else, also the parts it does not show.

When you correct words, their formatting stays. In a table inside a label, edit one cell at a time. Rosoom refuses changes that would remove the table. Joining sections separated by a line or replacing a label that contains a picture can still remove the line or picture. The inspector warns you before editing and <kbd>Ctrl+S</kbd> asks before saving.

## Export a copy

1. Choose **Export** on the toolbar, or run **Export a copy (.drawio / .odg / .vsdx / .svg / .png / .mmd / .dot)** from the command field.
2. Type a fresh path or choose PNG, SVG, GIF, JPEG or WebP. The extension chooses the format. A .drawio or OpenDocument copy keeps the whole document and has the same limits as saving. The choices below are only for pictures.
3. Choose **Current page**, **Selection only** or **All pages**. Selecting all pages adds a number such as -001 to each filename. Existing files stay untouched. Use **Next layer** and toggle the named layer to include or exclude it on the current page. Other pages use their visible layers.
4. Enter a scale percentage and a border in pixels. At 200%, a 100-pixel drawing with an 8-pixel border becomes 216 pixels wide. The PNG presets switch to PNG and set the longest side before padding to the original size, 3840 or 7680 pixels. Raster images can be up to 8192 pixels on each side.
5. Choose **Auto**, **Light** or **Dark** for the artwork. Use **Page** for the page background, **Solid** for opaque paper or **Transparent** to see through the picture. JPEG and GIF always use opaque paper. SVG keeps Arabic lettering as outlines, so the reader needs no matching font. Drawing programs such as Inkscape find the visible layers with their names, and the groups. Connectors with flow animation keep CSS dash motion in SVG (pausing when the viewer prefers reduced motion) and export as a looping animated GIF. Pages with numbered steps export one GIF frame per step.
6. For PNG or SVG, **Include a copy of my diagram** lets you open the picture in Rosoom or draw.io and edit it. The copy includes all pages and hidden layers, even when you export a selection. Leave this off when sharing only part of a document. Save edits to a new .drawio file.
7. Use <kbd>Tab</kbd> to move, <kbd>Space</kbd> to choose a button and <kbd>Esc</kbd> to cancel. Choose **Export**.

Exporting is not saving. If your diagram had unsaved changes, they are still unsaved.

## Print or save as PDF

1. Press <kbd>Ctrl+P</kbd>, click **Print** on the toolbar, or choose **File** > **Print**.
2. Look at the sheets. They are the sheets that will come out.
3. If the diagram has more than one page, choose **This page** or **All pages**.
4. Under **Fit to**, choose **One sheet**, or up to **4 sheets across** to make a poster. **Overlap for gluing** repeats a strip at the edges, so the sheets are easy to join. **Scale** goes with one sheet: **Fit to page** makes a large drawing smaller and leaves a small one as it is, **Actual size** uses the size of the page in the diagram, and **Custom** takes a percentage. A poster sets the scale itself.
5. Choose the printer, copies, paper, margins, sides and color.
6. Click **Print**, or click **Save as PDF** and choose a name.

For posters, choose **Sheet labels** in English or Arabic and turn on **Cut marks** as needed. The letter names the row from the top and the number counts columns from the left. B2 is the second sheet in the second row. Set **Overlap for gluing** to none or 5, 10, 15 or 20 mm. Trim one edge at the marks and align the repeated strip before gluing. Labels and marks use only the margins, even with margins set to none. They appear in print and saved PDFs only when a drawing spans several sheets.

The PDF keeps the text, so you can search and copy it, in Arabic too. Text inside a picture becomes shapes. The colors are those of the drawing, also when the page on screen is dark.

Limits of printing:

- A page that cannot be drawn is left out of **All pages**, and the window names it.
- On Windows, each page goes to the printer as a picture of up to 600 dots per inch. A PDF you save keeps the text as text.
- On macOS and Linux, a print job uses one paper size: that of the first page, or the usual paper of the printer if it does not have that size. A larger page becomes smaller to fit.
- The PDF has no accessibility tags. A screen reader can read its words, but does not learn what is a shape and what is a line between shapes.

Web links of shapes and of words work in the PDF too.

### Edit a PDF again

A PDF is made for reading. Turn on **Include the editable diagram** in the print window before you save, and the PDF holds the diagram as well. Open that file in Rosoom or draw.io to edit it, with nothing lost.

The diagram inside has all pages and hidden layers, also when you save only this page. Leave the switch off when you share only a part. It is off each time you open the window.

<kbd>Ctrl+S</kbd> does not change the PDF. It opens **Save as** for a new `.drawio` file. A PDF without a diagram inside cannot be opened.

You can print a view-only drawing too. If a page has parts that Rosoom does not show, the print window names them. It also tells you when a page has so many patterns that some are printed as one color.

## Close with unsaved changes

When you close the window with changes that are not saved, Rosoom asks: “Save changes to ‘name’ before closing?”

- **Save** saves the diagram and then closes the window. A diagram without a file goes to **Save as** first. If you cancel that, or the file cannot be saved, the window stays open and nothing is lost. If a field still has a value that Rosoom cannot use, it says which one and takes you back to it.
- **Keep editing** goes back to your diagram. <kbd>Esc</kbd> and a click beside the question do the same.
- **Discard changes** closes the window without saving. The changes are lost.

A name, an address or a number in the panel that you typed without <kbd>Enter</kbd>, and a design that you picked but did not apply, go into the diagram first, so the question counts them and says so. The same is true for what you changed in **Edit data** or **Edit style**. If one cannot be used, the window stays open and says why.

When the computer shuts down or restarts, or when you sign out, Rosoom asks about unsaved changes as it does when you close it, on Windows and on a Mac. An installer that closes open apps on Windows waits for the same question. A print job or a save that is still running holds up the shutdown too. Otherwise nothing is held up.

- On Windows, the shutdown screen says that Rosoom has unsaved changes. Choose Cancel there to get to the question. If you choose “Shut down anyway” instead, Rosoom closes without an answer and offers a copy of your work the next time.
- A Mac stops the shutdown. Answer the question, then shut down again.

On Linux there is no question at a shutdown, only the copy of your work that comes back the next time.

## Get unsaved work back

While you work, Rosoom keeps a copy of what is not saved yet. It makes the copy when you pause for a few seconds, and at once when the computer shuts down or restarts, or when you sign out, in case you shut down without an answer to its question. What you are still typing in a label, a table cell or a field of the panel is in the copy too.

The next time you start Rosoom without a file, or open the same file, it says **Unsaved work was found**, with the name of the file, the age of the copy and the folder of the file.

- **Restore** shows the work again as unsaved changes. Your file stays as it is until you save. If another program changed the file in the meantime, Rosoom asks before it replaces it.
- **Later** keeps the copy. Rosoom asks again the next time.
- **Delete the copy** removes it for good.

If the copy does not have everything that was in the diagram, the question says what is missing. A copy from a newer version of Rosoom stays as it is, and Rosoom tells you to update.

Rosoom deletes the copy when you save, or when you choose **Discard changes**. The copies are on your computer only, in the `recovery` folder inside the data folder of the app. On Linux that is `~/.local/state/Rosoom`. They do not replace saving: work from the last few seconds before a power cut can be missing.

## View-only drawings

A drawing that opens view only cannot be saved or exported. To edit it, open it in draw.io, if draw.io can open it, and save it as `.drawio`.

A draw.io file can also be marked as locked. The line at the top then says: “This file is locked for reading.” Choose **Edit** on the toolbar and confirm to edit it. The file stays locked after you save.

## File variables and settings

To change a value on every page, select a shape, press <kbd>Ctrl+M</kbd> and choose **File**. Add `project` with the value `مشروع A` and press <kbd>Ctrl+Enter</kbd>. Labels with **Show values in the label** turned on show that value wherever you wrote `%project%`, unless a closer value takes precedence. Exports show the value. The draw.io file keeps the placeholder. Undo and Redo apply to the whole change.

Saving also keeps the print scale, embedded font settings, grid, page settings, math, shadows, theme and custom extensions for draw.io. Some settings only take effect when you reopen the file in draw.io.

## Export an interactive web page

From File choose **Export interactive web page**, enter a new .html path and choose **Export**. The file works offline and includes the editable drawing, all pages, hidden layers and shape data. Share it only with people who may see all that information.

Choose a page and switch layers or tags on and off. Drag or use the arrow keys to pan. Use the wheel, <kbd>+</kbd> or <kbd>-</kbd> to zoom, <kbd>0</kbd> to fit and <kbd>1</kbd> for actual size. Press <kbd>Ctrl+F</kbd> to search all pages. Use <kbd>Enter</kbd> or <kbd>Shift+Enter</kbd> to jump between matches. Search reveals filtered results. Hover over a shape for details. Following a web link may require a connection.

Use **Open** in Rosoom to edit the exported page. Save the drawing as .drawio or export a new web page. Browser view changes stay in the browser.

## Import from other diagram tools

Rosoom imports standard export files offline on your computer without sending anything over the network:

- **Excalidraw** (`.excalidraw` and `.json`): rectangles, rounded rectangles, ellipses, diamonds, frames, text, bound labels, arrows and lines with shape bindings, freehand polylines, groups, colors and Arabic right-to-left text.
- **GraphML** (`.graphml`): yEd shape nodes, group containers, polyline and curved edges, colors and labels, plus standard GraphML nodes and edges with automatic layered layout when coordinates are absent.
- **Gliffy** (`.gliffy` and `.gon`): stages, layers, shapes, formatted labels, styles and constrained orthogonal or curved connectors.
- **Lucidchart** (`.lucid` packages and standard JSON or GraphML exports): pages, flowchart shapes, sticky notes, containers and connected lines with waypoints and labels.
- **Miro** (board `.json`, `.rtb` backups and Miro `.svg` exports with board metadata): frames, sticky notes, cards, shapes, text and connectors.

Mermaid and Graphviz files open in the same way. See [Open formats](02-open-and-save.md#open-formats).

To bring a diagram in:

1. Press <kbd>Ctrl+O</kbd>, drag the file onto the window, or press <kbd>Ctrl+K</kbd> and choose **Import from Lucidchart, Gliffy, Miro, GraphML, Excalidraw or Graphviz**.
2. Edit the imported shapes, labels and connectors as usual. If the source file contained vendor-specific widgets such as web embeds, hosted videos or external smart tables, Rosoom lists the omitted items honestly in the status bar.
3. Press <kbd>Ctrl+S</kbd> or <kbd>Ctrl+Shift+S</kbd> to save your diagram as a standard `.drawio` file that opens in both Rosoom and draw.io. Your original export file on disk is never overwritten.

## Compare two versions of a diagram

Compare your open diagram against an earlier or newer `.drawio` or `.vsdx` file on disk without modifying either file:

1. Open an editable diagram, then press <kbd>Ctrl+Shift+B</kbd>, click **Compare versions** in the status bar, or run **Compare diagram versions** from <kbd>Ctrl+K</kbd>.
2. Choose the other diagram file on disk. Neither the open diagram nor the file on disk is altered, and your undo history stays untouched.
3. Inspect the visual highlights on the canvas and the change list: **Added** (`+`), **Removed** (`−`, shown at its former position), **Moved / resized** (`⇄`, showing both old and new bounds) and **Text / style** (`✎`).
4. Click any row or press <kbd>↑</kbd>, <kbd>↓</kbd>, <kbd>Page Up</kbd>, <kbd>Page Down</kbd>, <kbd>Home</kbd>, <kbd>End</kbd> and <kbd>Enter</kbd> to jump directly to that shape or connector, even on another page. Screen readers announce the position, page name and exact change summary.
5. Choose **Choose file…** in the panel to compare against another version, or press <kbd>Esc</kbd> to close the comparison overlay.

## Plug-ins, macros and safe automation

When you open a `.drawio` file that requests draw.io plug-ins (`plugins`, `customPlugins`, `<plugin>`, HTML `<script>` tags or `javascript:` links) or a Visio package (`.vsdm`, `.vssm`, `.vstm` or `.vsdx` with `vbaProject.bin`) that contains VBA macros, Rosoom displays a security notice under the title bar.

- **Never executed.** Rosoom never loads external plug-in scripts, never runs JavaScript inside labels or links, and never executes Visio VBA macros. Nothing is fetched over the network.
- **Kept untouched on save.** When you edit the diagram and save it, Rosoom preserves the plug-in attributes, `<plugin>` tags and `vbaProject.bin` macro streams intact so colleagues who open the file in draw.io or Visio lose nothing.
- **Keyboard access.** Press <kbd>F6</kbd> to focus the notice bar, and press <kbd>Esc</kbd> or choose **Dismiss notice** to hide it while you work.
- **Safe built-in automation.** Instead of running arbitrary scripts, use Rosoom's offline built-in tools: **Diagram from text · SQL, PlantUML, Mermaid** from <kbd>Ctrl+K</kbd>, `%name%` placeholders in **Edit data** (<kbd>Ctrl+M</kbd>), **Find and replace** (<kbd>Ctrl+H</kbd>), **Auto layout** (<kbd>Ctrl+Shift+A</kbd>) and **Compare diagram versions** (<kbd>Ctrl+Shift+B</kbd>).
