# Open and save

## New from a template

1. Press <kbd>Ctrl+N</kbd>, or choose **File** > **New from template**.
2. Type to search in English or Arabic. Or choose a group: **All**, **Business**, **Technology** or **Planning**.
3. Each card shows a preview. Choose a card to open it, or move to it with the arrow keys and press <kbd>Enter</kbd>.

The templates include a blank diagram, a three-tier web app, Kubernetes orders, event processing, a hybrid network, a data pipeline, an organisation chart, a UML diagram, a database, a swimlane diagram, a flowchart, a message sequence, a mind map, a floor plan and a timeline.

If you have unsaved changes, Rosoom asks: *Discard unsaved changes and open template?* Choose **Discard changes** to open the template, or **Keep editing** to go back to your diagram.

## Open a file

1. Press <kbd>Ctrl+O</kbd>, choose **File** > **Open**, or run **Open file** from the command field.
2. If you have unsaved changes, Rosoom asks: *Discard unsaved changes and open another file?* Choose **Discard changes** to continue, or **Keep editing**.
3. Choose the file.

If Rosoom cannot read the file, your diagram stays as it was. A message says: *Could not open “name”. The current diagram is unchanged.* A file larger than 80 MB is not opened.

## Save as

Saving writes the whole diagram, with all its pages, to a new `.drawio` file. An existing file is never replaced, so each save needs a new name.

1. Press <kbd>Ctrl+S</kbd>, or choose **File** > **Save as**.
2. The **Save as · .drawio** dialog shows a path that ends in `diagram.drawio`. Keep it if no file has that name, or type a new one.
3. Choose **Save**.

Rosoom does not save inside its own program folder.

### What can be lost

Rosoom writes your changes into the draw.io file you opened, and keeps nearly everything else. Two things can be lost:

- **Variables and settings of the whole file** are always lost, and no message tells you. These are, for example, a value that fills in `%project%` on every page, the print scale and embedded fonts.
- **The formatting of a label** can be lost when you change its words. Bold parts, colours, lists and links then become plain text. The dialog warns you: *Edited labels that could not keep their formatting will be saved as plain text, without inline styles or embedded links. Choose a new path.*

For some draw.io files the dialog also says: *This copy flattens groups, omits metadata and simplifies styles. Choose a new path.*

Your original file does not change. Keep it until you have checked the new one.

## Export a copy

1. Choose **Export** on the toolbar, or run **Export a copy (.drawio / .svg / .png)** from the command field.
2. Type a path. The last part chooses what you get:
   - `.drawio` writes the whole diagram. What a save can lose, this can lose too.
   - `.svg` or `.png` writes the current page as a picture.
3. For a picture, choose the background: **Any background**, **Light**, **Dark** or **White**.
4. Choose **Export**.

Exporting is not saving. If your diagram had unsaved changes, they are still unsaved.

## Close with unsaved changes

When you close the window with changes that are not saved, Rosoom asks: *Discard unsaved changes?* Choose **Discard changes** to close, or **Keep editing** to go back.

## View-only drawings

A drawing that opens view only cannot be saved or exported. To edit it, open it in draw.io, if draw.io can open it, and save it as `.drawio`.
