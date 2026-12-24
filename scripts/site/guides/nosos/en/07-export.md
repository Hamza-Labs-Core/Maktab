# Export

Export writes the document to a new file. The file you opened does not change.

## Export a copy

1. Click **Export** in the ribbon, or run **Export…** from the command field or the **File** menu.
2. Your system's own window opens. Choose the folder and type a name.
3. End the name with the format you want: `.docx`, `.md`, `.html` or `.txt`. You can also choose the file type where the window has a list of types.
4. Click **Save**.

If there is already a file with that name, the system asks before it is replaced. **Cancel** changes nothing.

On a Linux desktop that has no such window, Nosos asks for the path instead, with a button for each format. There, it never replaces a file that already exists: enter another name.

## The formats

| Choice | File type | What you get |
| --- | --- | --- |
| `.docx` | Word file | The document, as with **Save as** |
| `.md` | Markdown | The text with Markdown marks |
| `.html` | Web page | The text as a web page |
| `.txt` | Plain text | The text only |

A name without an ending becomes a Word file.

## Print or save as PDF

1. Press <kbd>Ctrl+P</kbd>, click **Print** in the ribbon, or run **Print or save as PDF…** from the command field.
2. Look at the pages. They are the pages that will come out.
3. Choose the printer, copies, pages, paper, orientation, margins, scale, sides and color. For some pages only, type them like `1-3, 7`.
4. Click **Print**, or click **Save as PDF** and choose a name.

The first choice for the paper, the orientation and the margins is **As in the document**. The PDF keeps the text, so you can search and copy it, in Arabic too. Links and headings work in it as well.

Limits of printing:

- On Windows, each page goes to the printer as a picture of up to 600 dots per inch. A PDF you save keeps the text as text.
- On macOS and Linux, a print job uses one paper size: that of the first page, or the usual paper of the printer if it does not have that size. A larger page becomes smaller to fit.
- The PDF has no accessibility tags. A screen reader can read its words, but does not learn what is a heading, a list or a table.

Comments are printed at the end of the document, as on screen.

A dark page prints in the real colors of the document.

## What to know

- Exporting to `.docx` works like **Save as**: the new file becomes the one you are editing, and <kbd>Ctrl+S</kbd> saves over it from then on. A document that holds macros is written as `.docm`.
- A text export (`.md`, `.html`, `.txt`) does not save your work. The document still has unsaved changes. Use <kbd>Ctrl+S</kbd> to save. See [Save and Save As](04-save-and-save-as.md).
- You cannot export into the Nosos program folder. Choose your Documents folder or another one.
- The colors of the page are for the screen only. A dark page does not change what you export. See [Settings and themes](08-settings-and-themes.md#dark-page).
