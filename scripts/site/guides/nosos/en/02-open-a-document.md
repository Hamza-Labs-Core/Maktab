# Open a document

Nosos opens these files:

- OpenDocument text (`.odt`), the same in one XML file (`.fodt`) and OpenDocument templates (`.ott`);
- Word documents (`.docx`, `.docm`, `.doc`) and Word templates (`.dotx`, `.dotm`);
- Markdown (`.md`, `.markdown`);
- plain text (`.txt`) and Rich Text Format (`.rtf`).

Opening a template makes an untitled document. Press <kbd>Ctrl+S</kbd> to choose a new name. Nosos does not run macros. In RTF files it reads Unicode and legacy Arabic text, including Windows-1256.

## Open a Markdown file

Press <kbd>Ctrl+O</kbd> and choose the `.md` file. Headings, lists, tasks, quotes, code, tables, links and lines across the page appear as formatted text. An Arabic paragraph runs from right to left on its own.

- Pictures inside the file are shown. For a picture that is a separate file or a web address, you see its text. Nosos does not fetch anything.
- HTML and the block of settings at the top of some files stay as plain text, and are saved as they were.
- <kbd>Ctrl+S</kbd> saves Markdown again. See [What each format keeps](04-save-and-save-as.md#what-each-format-keeps).

## Start from a template

Choose **New from Template** in the File menu or press <kbd>Ctrl+Alt+N</kbd>. Search in English or Arabic, filter by category and choose the document language. Choose Business Letter, Report, Invoice, Meeting Minutes, Résumé or Project Proposal. Press <kbd>Enter</kbd> in the search field to open the first result.

You get an untitled copy. Press <kbd>Ctrl+S</kbd> to choose its name and location. If you already have work open, the copy opens in another window.

## Open a file

1. Press <kbd>Ctrl+O</kbd>, or click **File** and then **Open a document…**. You can also click **Open a document** in the **More** row.
2. Your system's own window opens, in the folder you opened a file from last. It lists the files Nosos reads. Choose one or several, then click **Open**.

On a Linux desktop that has no such window, Nosos asks for the path instead. Type it and press <kbd>Enter</kbd>, or click **Open**. A path that is wrapped in quotes, as a file manager's copy-as-path command gives, is accepted too.

## Open a Word 97–2003 file

Press <kbd>Ctrl+O</kbd>, choose the `.doc` file and press <kbd>Enter</kbd>. Nosos opens an editable copy. The older Word file notice offers **Save as**. Press <kbd>Ctrl+S</kbd> and choose a new `.docx` or `.odt` file. Your original stays unchanged.

Check the copy before sharing it. Basic text formatting, lists, right-to-left tables, inline PNG and JPEG pictures, notes and the first section’s headers and footers can carry over. Custom styles, list numbering, complex tables and page layout can change. Floating objects and macros are skipped. For an encrypted file or an earlier Word version, save an unencrypted `.docx` copy in Word first.

## Start a new document

Press <kbd>Ctrl+N</kbd>, or click **File** and then **New document**. The blank document opens in a new window, and the one you have open stays as it was. It runs right to left in the Arabic interface and left to right in the English one.

## Files you opened last

**File** lists the last 10 files you opened or saved, the newest first, each with its folder.

- Click a file to open it. You can also type part of its name in the command field.
- Click the pin beside a file to keep it at the top of the list. Click it again to let it go.
- **Not found** beside a file means that it is no longer at its place, or that its drive is not connected. If you choose it, Nosos asks whether to take it off the list.
- **Clear list** forgets every file except the pinned ones. The files themselves are not touched.

With the keyboard, choose a file with <kbd>↑</kbd> and <kbd>↓</kbd> and press <kbd>Enter</kbd>. The arrow towards the pin and then <kbd>Enter</kbd> pins the file. <kbd>Delete</kbd> takes it off the list.

A file in the system's folder for temporary files, such as one you open straight from a ZIP file, is not listed, because it is soon gone. Neither is an attachment you open from Outlook on Windows.

The list holds the paths of the files and nothing from inside them. It stays on this computer, in the data folder of Nosos.

## When a file takes a while

A network drive or a sleeping disk can take a minute to answer. Until then a line at the bottom of the window names the file that is opening, and you can go on working.

- Click the cross in that line, **Stop waiting**, if you no longer want the file. A new document stops the wait too.
- If a box such as **Paragraph** is open when the drive answers, the file opens after you close the box. What you typed in it stays.

## Where the file opens

- If the window still shows the blank document and you have not typed anything, the file opens in this window.
- If the window already holds a document, or you have typed in it, the file opens in a new window. The first window stays as it was.
- If you choose the file that is already open in this window, nothing changes.
- If you choose several files, each one gets its own window.

## If the file does not open

A line in the window names the file and gives the reason:

- **The file is damaged, or is not in a format that Nosos opens.** The file is not changed. Open it in the program that made it, or check that it has the right extension.
- **The file is too large or too complex to open.** Nosos reads files up to 64 MB. Split the file and try again.

If you typed the path and it is wrong, or the file cannot be read, the **Open a document** box stays open and says so. Check the path and that you are allowed to open the file.

## If the file opens for reading only

Some documents open with a line that says you cannot edit them here:

- Part of the document could not be read. Saving is off, so that your file stays as it is.
- The document is too long to show in full.
- The document holds no text that can be edited.
- The author turned on **Restrict editing** in Word. You can still save a copy with **Save as**.

You can read, find and copy in these documents. To change them, use the program that made them.

## Close a document

Click **Close** in the title bar. If you have unsaved changes, Nosos asks **Save your changes?** See [Save and Save As](04-save-and-save-as.md).

## Reading equations

Use the Left and Right arrow keys to move across a formula. Each equation moves as one object. At its edge, a screen reader can read its description in the interface language. For example, a stacked fraction may be read as “fraction one over two, end fraction”. <kbd>Shift</kbd> with an arrow selects the whole equation. <kbd>Delete</kbd> removes it, and Undo restores it.

Word equations and OpenDocument MathML can appear within a sentence or on a separate line. Nosos displays fractions, roots, powers, sums, integrals, brackets and matrices. Direction and digit settings come from the file. Save in the original format to keep the equation. To change a Word equation, place the cursor beside it and use **Insert or edit an equation…**. OpenDocument MathML stays read-only.

## Save an embedded file

An embedded file appears as a preview or a card with its name and application. Press <kbd>Alt+Q</kbd> and choose **Save embedded file…**. Select the file with the arrow keys. A preview cannot tell you whether a file is safe.

Read the warning. If you trust the source, press <kbd>Tab</kbd> to reach the confirmation box and <kbd>Space</kbd> to check it. Choose a new file name and press **Save**. Nosos does not open the saved file. Scan it before opening it elsewhere. Press <kbd>Esc</kbd> to cancel.
