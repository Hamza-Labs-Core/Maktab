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
2. Your system's own window opens and suggests a name. For a new document it is `Untitled.docx` in your Documents folder. For an open file it is the same name with `-edited` added, beside the file. For a temporary copy, such as a mail attachment, it is in your Documents folder.
3. Choose the folder and the name, then click **Save**. If you leave out the ending, Nosos adds `.docx`, or `.docm` when the document holds macros.

If there is already a file with that name, the system asks before it is replaced. **Cancel** changes nothing.

On a Linux desktop that has no such window, Nosos asks for the path instead. There, it never replaces a file that already exists: enter another name.

After **Save as**, the new file is the one you are editing. <kbd>Ctrl+S</kbd> saves over it from then on.

## Close with unsaved changes

When you click **Close** with unsaved changes, Nosos asks whether to save them, and names the file.

- **Save** saves, then closes the window. A new document first asks for a name. If you cancel the save, or it fails, the window stays open with your changes.
- **Keep editing**, or <kbd>Esc</kbd>, keeps the window open.
- **Discard changes** closes the window without saving.

What you changed in an open box, such as **Page setup**, or typed in a field without <kbd>Enter</kbd>, goes into the document first, so the question counts it and says so. If a value cannot be used, the window stays open and says why. A new **author name** is not part of the document, so the window stays open until you choose **Save** or **Cancel** there.

## Your work if Nosos closes unexpectedly

While a document has unsaved changes, Nosos keeps a copy of it in its own folder, every 10 seconds. The next time Nosos opens that document, or starts with no document, a box says **Unsaved work was found**, with the name of the file, its folder and how long ago the copy was made.

- **Restore** brings the work back. It is not saved until you save it.
- **Delete the copy** throws the work away.
- **Later** closes the box. The work is offered again next time.

Saving or discarding removes the copy.

## When the computer shuts down

When the computer shuts down or restarts, or when you sign out, Nosos asks about unsaved changes as **Close** does, on Windows and on a Mac. An installer that closes open apps on Windows waits for the same question. A print job or a save that is still running holds up the shutdown too. Otherwise nothing is held up.

- On Windows, the shutdown screen says that Nosos has unsaved changes. Choose Cancel there to get to the question. If you choose “Shut down anyway” instead, Nosos closes without an answer and offers a copy of your work the next time.
- A Mac stops the shutdown. Answer the question, then shut down again.

**Quit** from the Dock asks too.

Nosos also makes its copy at once, in case you shut down anyway. On Linux there is only the copy, without a question, and it depends on the desktop. Some close apps at sign-out without telling them first. Then the changes of the last 10 seconds can be missing.

## If a save was cut short

If the computer stops in the middle of a save, the file on the disk stays whole. If another version was left beside it, a notice gives its name the next time you open the document. Nosos tells you once and does not delete that version.

## If the file can't take your changes

A change can be refused when you save, because the file has no safe way to hold it. Nothing is written then, and the file stays as it was. The box **Save a copy of your work?** says why and offers a new file.

1. Change the path if you want, then click **Save a copy**. The new file has all of your text. The box names what it lacks, such as the styles of the file or its macros.
2. Your changes are still in the window. Undo the change that was refused to save into the file itself.

The copy that Nosos keeps for a crash is made in the same way. If you restore one like that, a notice names what it lacks, and saving asks for a new name.

## What you cannot do

- You cannot save inside the Nosos program folder. Updates replace that folder. Choose your Documents folder or another one.
- See [Export](07-export.md) to write the text in another format.
