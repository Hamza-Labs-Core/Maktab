# Open a presentation

## Open a file

- Press <kbd>Ctrl+O</kbd>, or click **File** and then **Open…**. The window of your system for opening files appears, in the folder you used last. Choose one file, or several.
- Double-click a `.pptx` or `.odp` file that opens with Shara2e7.
- From a terminal: `shara2e7 deck.pptx`.

Every presentation opens in a window of its own. The one you had open stays as it is.

Some Linux desktops have no such window. There, a box asks for the path of the file.

Shara2e7 reads files up to 32 MB.

## Recent files

The **File** menu lists the ten files you opened or saved last, with their folders. You also find them in the command field: press <kbd>Ctrl+K</kbd> and type part of the name.

- **Keep a file at the top:** click the pin beside it. With the keyboard, go to the file, press the arrow key towards the pin, then <kbd>Enter</kbd>.
- **Take a file off the list:** go to it and press <kbd>Delete</kbd>. The file itself is not deleted.
- **Empty the list:** click **Clear list**. Pinned files stay.

If a file was moved or deleted, Shara2e7 says so and offers to take it off the list. **Not found** beside a file means that it is no longer at its place, or that its drive is not connected. If a drive is slow to answer, a line at the bottom of the window names the file that is opening, and you can go on working.

Files in the folder for temporary files, such as an attachment opened from a mail, are not listed.

The list stays on your computer. It holds names and folders only. **Delete my data**, when you remove the app, deletes it too.

## What happens next

1. The window opens at once on the slides of the file.
2. Shara2e7 prepares the slides for editing in the background. The status bar says **Preparing for editing…**. Until it ends, nothing can be edited, and saving says **The presentation is still loading. Try again in a moment.**
3. A moment later the slides are editable.

## If the slides cannot be edited

Some presentations stay open for reading only. A line says why:

- **Part of this presentation could not be read, so it is open for reading only.**
- **The editor does not support the size or contents of this presentation, so it is open for reading only.**

In such a presentation, you can read, show the slides and follow links. You cannot edit or save.

## Slides that open as pictures

Every OpenDocument slide opens as one picture. So does a slide of a PowerPoint file that is built in an unusual way. A line says **Some slides opened as images, so individual elements can't be edited.** Click **Dismiss** to close the line.

You can still write the speaker notes of such a slide, and place new objects on top of its picture.

**When the slides are written again, such a slide becomes a picture in the file.** Shara2e7 asks first. Its text and objects cannot be edited in any program, and its links do not work. Keep the original file.

## Follow a link

- While you edit, hold <kbd>Ctrl</kbd> and click the link. This works on a slide you have not changed since you opened the file.
- In a presentation that is open for reading only, click the link.

A web or mail link opens only after you check the address and click **Open in browser**. A link to another slide goes to that slide.

## If the file does not open

An empty window opens and a line names the file. Check that the file is a `.pptx` or `.odp` presentation, that it has no password and that it is not damaged. See [A file does not open](11-fix-problems.md#a-file-does-not-open).

## Close a presentation

Click **Close** in the title bar.

- With no changes, the window closes at once. Nothing is saved and nothing is asked.
- With unsaved changes, Shara2e7 asks whether to save them first. Click **Save** to save and close, **Keep editing** to stay, or **Discard changes** to close without saving. See [Save and export](07-save-and-export.md).
