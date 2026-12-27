# Open and save

## New from a template

1. Press <kbd>Ctrl+N</kbd>, or choose **File** > **New from template**.
2. Type to search in English or Arabic. Or choose a group: **All**, **Business**, **Technology** or **Planning**.
3. Each card shows a preview. Choose a card to open it, or move to it with the arrow keys and press <kbd>Enter</kbd>.

The templates include a blank diagram, a three-tier web app, Kubernetes orders, event processing, a hybrid network, a data pipeline, an organization chart, a UML diagram, a database, a swimlane diagram, a flowchart, a message sequence, a mind map, a floor plan and a timeline.

If you have unsaved changes, Rosoom asks whether to save them before it uses the template. The answers are the same as when you [close with unsaved changes](02-open-and-save.md#close-with-unsaved-changes).

## Open a file

1. Press <kbd>Ctrl+O</kbd>, choose **File** > **Open**, or run **Open file** from the command field.
2. If you have unsaved changes, Rosoom asks whether to save them first. The answers are the same as when you [close with unsaved changes](02-open-and-save.md#close-with-unsaved-changes).
3. Choose the file.

If Rosoom cannot read the file, your diagram stays as it was. A message says: “Could not open ‘name’. The current diagram is unchanged.” A file larger than 80 MB is not opened.

## Save

Press <kbd>Ctrl+S</kbd>, or choose **File** > **Save**. Rosoom writes the whole diagram, with all its pages, to the open file. It writes the new version beside the file, checks it, and only then puts it in place of the old one.

A new diagram has no file yet, so the **Save as · .drawio** dialog opens.

Rosoom asks before it saves in two cases:

- **The file would lose something.** The question names it. See [What can be lost](02-open-and-save.md#what-can-be-lost).
- **Another program changed the file after you opened it.** Replacing the file discards those changes.

**Save a copy** keeps the file and asks for a new name. **Replace anyway** writes over the file. **Cancel** goes back.

If the file cannot be replaced, a message says why. It can be read-only, open in another program or have more than one name on the disk. Save a copy instead.

### After an interrupted save

If the computer stops during a save, Rosoom tells you the next time you open the file. It asks once. **Open it** opens the other version, **Delete it** removes it, and **Keep it** leaves it beside your file.

## Save as

1. Press <kbd>Ctrl+Shift+S</kbd> or <kbd>F12</kbd>, or choose **File** > **Save as**.
2. The **Save as · .drawio** dialog shows a path that ends in `diagram.drawio`. Its file name is selected, so you can type another one at once. Keep it if no file has that name.
3. Choose **Save**.

**Save as** never replaces a file. Rosoom does not save inside its own program folder.

### What can be lost

Rosoom writes your changes into the draw.io file you opened, and keeps everything else, also the parts it does not show.

When you correct words, their formatting stays. In a table inside a label, edit one cell at a time. Rosoom refuses changes that would remove the table. Joining sections separated by a line or replacing a label that contains a picture can still remove the line or picture. The inspector warns you before editing and <kbd>Ctrl+S</kbd> asks before saving.

## Export a copy

1. Choose **Export** on the toolbar, or run **Export a copy (.drawio / .svg / .png)** from the command field.
2. Type a path. The last part chooses what you get: `.drawio` writes the whole diagram, and `.svg` or `.png` writes the current page as a picture. What a save can lose, a `.drawio` copy can lose too.
3. For a picture, choose the background: **Any background**, **Light**, **Dark** or **White**. For a `.png`, also choose its size: **PNG as drawn**, **PNG in 4K** (3840 pixels on the longest side) or **PNG in 8K** (7680 pixels). Choosing a size changes the end of the path to `.png`. An `.svg` is sharp at any size.
4. Choose **Export**.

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
