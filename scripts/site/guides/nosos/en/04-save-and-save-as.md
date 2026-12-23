# Save and Save As

## Save over the open file

Press <kbd>Ctrl+S</kbd>, click **Save** in the title bar, or click **File** and then **Save**.

- The new file is written in full beside the old one and checked, then it takes the place of the old one. If saving fails, the old file stays as it was.
- If another program changes the file at the very moment of the save, its version is kept beside the file. A notice gives its name.
- Only the paragraphs you changed are written. Pictures, headers, footers, notes, comments, tracked changes, styles and everything else in the file stay as they were.
- Nothing is written when there is nothing to save.

This works for Word files: `.docx` and `.docm`.

## When Save asks for a new name

<kbd>Ctrl+S</kbd> opens **Save as** instead when:

- the document is new and has no file;
- the file is an `.odt` file. The lock button in the status bar is named **Not a Word file. Your work is saved to a new file**;
- the file is read-only for you, or it is a temporary copy, such as a mail attachment;
- the file changed on disk since you opened it. Nosos tells you, so that neither version is lost;
- the file is open in another program. Close it there and try again, or save under a new name;
- the file has more than one name on the disk (a hard link), or properties that a save cannot keep.

## Save As

1. Press <kbd>Ctrl+Shift+S</kbd> or <kbd>F12</kbd>, click **File** and then **Save as…**, or click **Save as** in the **More** row.
2. The **Save as** box shows a path. For a new document it is `Untitled.docx` in your Documents folder. For an open file it is the same name with `-edited` added, beside the file. For a temporary copy, such as a mail attachment, it is in your Documents folder.
3. Change the path if you want, then press <kbd>Enter</kbd> or click **Save**.

**Save as** never replaces a file that already exists. If the path is taken, enter a new name in the same box. The name must end in `.docx`, or in `.docm` when the document holds macros.

After **Save as**, the new file is the one you are editing. <kbd>Ctrl+S</kbd> saves over it from then on.

## Close with unsaved changes

When you click **Close** with unsaved changes, Nosos asks **Save your changes?**

- **Save** saves, then closes the window. A new document first asks for a name.
- **Discard changes** closes the window without saving.
- **Cancel** keeps the window open.

## Your work if Nosos closes unexpectedly

While a document has unsaved changes, Nosos keeps a copy of it in its own folder, every 10 seconds. The next time Nosos opens that document, or starts with no document, a box says **Unsaved work was found**, with the name of the file and how long ago the copy was made.

- **Restore** brings the work back. It is not saved until you save it.
- **Delete the copy** throws the work away.
- **Later** closes the box. The work is offered again next time.

Saving or discarding removes the copy.

## If a save was cut short

If the computer stops in the middle of a save, the file on the disk stays whole. If another version was left beside it, a notice gives its name the next time you open the document. Nosos tells you once and does not delete that version.

## What you cannot do

- You cannot save inside the Nosos program folder. Updates replace that folder. Choose your Documents folder or another one.
- See [Export](07-export.md#export) to write the text in another format.
