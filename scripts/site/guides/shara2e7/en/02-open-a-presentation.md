# Open a presentation

## Open a file

- Double-click a `.pptx` or `.odp` file that opens with Shara2e7.
- From a terminal: `shara2e7 deck.pptx`.

Shara2e7 reads files up to 32 MB.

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

Every OpenDocument slide opens as one picture. So does a PowerPoint slide with content the editor does not hold, such as a chart, a video, a link, a group of shapes, a gradient or a cropped picture. A line says **Some slides opened as images, so individual elements can't be edited.** Click **Dismiss** to close the line.

You can still write the speaker notes of such a slide, and place new objects on top of its picture.

**When the slides are written again, such a slide becomes a picture in the file.** Shara2e7 asks first. Its text and objects cannot be edited in any program, and its links do not work. Keep the original file.

## Follow a link

- While you edit, hold <kbd>Ctrl</kbd> and click the link. This works on a slide you have not changed since you opened the file.
- In a presentation that is open for reading only, click the link.

A web or mail link opens only after you check the address and click **Open in browser**. A link to another slide goes to that slide.

## If the file does not open

A message box says why. Check that the file is a `.pptx` or `.odp` presentation and that it is not damaged.

## Close a presentation

Click **Close** in the title bar.

- With no changes, the window closes at once. Nothing is saved and nothing is asked.
- With unsaved changes, a box asks **Discard unsaved changes?** Click **Discard changes** to close without saving, or **Cancel** to stay. To save first, click **Cancel**, then press <kbd>Ctrl+S</kbd>. See [Save and export](07-save-and-export.md#save-and-export).
