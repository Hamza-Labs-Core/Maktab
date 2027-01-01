# Export

Export writes the document to a new file. The file you opened does not change.

## Export a copy

1. Click **Export** in the ribbon, or run **Export…** from the command field or the **File** menu.
2. Your system's own window opens. Choose the folder and type a name.
3. End the name with the format you want: `.docx`, `.odt`, `.md`, `.txt`, `.fodt`, `.ott`, `.rtf` or `.html`. You can also choose the file type where the window has a list of types.
4. Click **Save**.

If there is already a file with that name, the system asks before it is replaced. **Cancel** changes nothing.

On a Linux desktop that has no such window, Nosos asks for the path instead, with a button for each format. There, it never replaces a file that already exists: enter another name.

## The formats

| Choice | File type | What you get |
|---|---|---|
| `.docx` | Word file | The document, as with **Save as** |
| `.odt` | OpenDocument text | The document, as with **Save as** |
| `.fodt` | OpenDocument text in one XML file | The document, as with **Save as** |
| `.ott` | OpenDocument template | The document, as with **Save as** |
| `.rtf` | Rich Text Format | The document, as with **Save as** |
| `.md` | Markdown | A copy with headings, lists, tables, links and pictures |
| `.txt` | Plain text | A copy of the text only |
| `.html` | Web page | A copy of the text as a web page |

A name without an ending takes the format chosen in the list of types, which starts with that of the open document. See [What each format keeps](04-save-and-save-as.md#what-each-format-keeps).

## Print or save as PDF

1. Press <kbd>Ctrl+P</kbd>, click **Print** in the ribbon, or run **Print or save as PDF…** from the command field.
2. Look at the pages. They are the pages that will come out.
3. Choose the printer, copies, pages, paper, orientation, margins, scale, sides and color. For some pages only, type them like `1-3, 7`.
4. Click **Print**, or click **Save as PDF** and choose a name.

If the document has comments, **Print comments** is on when you open the print window. Turn it off to leave out both the marks in the text and the comments at the end. The preview, printed pages and PDF reflect your choice. The document keeps its comments.

The first choice for the paper, the orientation and the margins is **As in the document**. The PDF keeps the text, so you can search and copy it, in Arabic too. Links and headings work in it as well.

Limits of printing:

- On Windows, each page goes to the printer as a picture of up to 600 dots per inch. A PDF you save keeps the text as text.
- On macOS and Linux, a print job uses one paper size: that of the first page, or the usual paper of the printer if it does not have that size. A larger page becomes smaller to fit.
- The PDF has no accessibility tags. A screen reader can read its words, but does not learn what is a heading, a list or a table.

Comments are printed at the end of the document, as on screen.

A dark page prints in the real colors of the document.

## What to know

- Exporting to `.docx`, `.odt`, `.fodt`, `.ott` or `.rtf` works like **Save as**: the new file becomes the one you are editing, and <kbd>Ctrl+S</kbd> saves over it from then on. A document that holds macros is written as `.docm`.
- A text export (`.md`, `.html`, `.txt`) does not save your work. The document still has unsaved changes. Use <kbd>Ctrl+S</kbd> to save. To go on working in a Markdown or text file, use **Save as** instead. See [Save and Save As](04-save-and-save-as.md).
- You cannot export into the Nosos program folder. Choose your Documents folder or another one.
- The colors of the page are for the screen only. A dark page does not change what you export. See [Settings and themes](08-settings-and-themes.md#dark-page).

## Export from a terminal

`nosos export report.odt -o report.md` writes the document in the format that the name ends with. `--format=` names it instead: `docx`, `odt`, `fodt`, `ott`, `rtf`, `md`, `txt`, `html` or `pdf`. Without a name, Markdown, plain text and web pages are written to the terminal. A file that exists is replaced only with `--force`.

`nosos new notes.md` makes a blank document in the format that the name ends with. Add `--rtl` for a document from right to left.

## Mail merge

1. Put one person on each row. Use unique column names on the first row. Save as UTF-8 CSV or TSV, or use the first sheet of an XLSX or ODS workbook. Store postal codes as text to keep leading zeros.
2. Place the cursor in the letter. Press <kbd>Alt+Q</kbd>, find **Mail merge…** and press <kbd>Enter</kbd>. Paste the list path and choose **Load**. Use <kbd>Tab</kbd> or <kbd>Shift+Tab</kbd> to move between controls and <kbd>Space</kbd> to press a button.
3. Choose a column and **Insert field**. Repeat for each field. **Greeting line** uses Name and Gender (male or female). **Address block** uses Name, Address, City, Postal Code and Country. Arabic headers work too. Select **Arabic greetings and digits** for Arabic forms and digits. Set the paragraph direction to right to left in the editor. Fields also work in headers and footers, for all pages, first pages and even pages.
4. Save the template as DOCX to keep Word fields. Leave each field together when formatting. The list is separate. Load it again when reopening the template.
5. Open **Mail merge…** again. Type part of a value in **Filter rows** and choose **Preview**. Use **Previous**, **Next**, **Exclude** and **Include** to review the matching rows. The preview also shows the header and footer, and lists each field with the place it is in. A field that the list has no column for is marked. Reload the list to reset exclusions.
6. Enter a new output path. **DOCX**, **ODT** and **PDF** combine the included matches with a page break between people. **One file each** adds the record number to each DOCX name. Existing files are kept. If writing stops, check for files already created.
7. For e-mail, include an Email column. Preview a person, enter a subject and choose **Open draft for this person…**. Confirm the link, review the plain text in your mail program and send it there. Repeat for each person. Long messages may exceed your mail program’s link length limit.
