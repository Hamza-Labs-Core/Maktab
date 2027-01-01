# Open a presentation

## Open a file

- Press <kbd>Ctrl+O</kbd>, or click **File** and then **Open…**. The window of your system for opening files appears, in the folder you used last. Choose one file, or several.
- Double-click a `.pptx`, `.ppt`, `.pptm`, `.ppsx`, `.potx`, `.odp` or `.otp` file that opens with Shara2e7.
- From a terminal: `shara2e7 deck.pptx`.

Every presentation opens in a window of its own. The one you had open stays as it is.

Some Linux desktops have no such window. There, a box asks for the path of the file.

Shara2e7 reads files up to 32 MB. Embedded video and sound do not count, up to 512 MB.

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

## Read-only objects on an editable slide

A notice lists the kinds of content you cannot edit on the current slide, such as charts without data, some kinds of SmartArt, embedded OLE objects and 3D models. Press <kbd>F6</kbd> to focus the notice and <kbd>Esc</kbd> to dismiss it. Select an object to see its details in the Inspector.

You can still edit text, shapes, tables, pictures and groups around these objects. If only an outline or effect is read-only, you can still edit the text of the shape. An object may appear as a placeholder. Leave it in place and save as PowerPoint to keep the original content.

## If the slides cannot be edited

Some presentations stay open for reading only. A line says why:

- **Part of this presentation could not be read, so it is open for reading only.**
- **The editor does not support the size or contents of this presentation, so it is open for reading only.**

In such a presentation, you can read, show the slides and follow links. You cannot edit or save.

## OpenDocument presentations

In an OpenDocument presentation, select a text box, shape, picture or table with <kbd>Tab</kbd> or <kbd>Shift+Tab</kbd>. Press <kbd>F8</kbd> to inspect its name and alternative text with a screen reader. You can edit speaker notes and solid backgrounds too. Arabic paragraphs and lists keep their right-to-left direction.

Save as `.odp` to retain the original data for unchanged objects, or save a `.pptx` copy for PowerPoint. An unsupported object may appear as a picture or placeholder. You can still edit the objects around it.

## Slides that open as pictures

A slide that exceeds editing limits may open as one picture. A line says **Some slides opened as images, so individual elements can't be edited.** Click **Dismiss** to close the line.

You can still write the speaker notes of such a slide, and place new objects on top of its picture.

If saving would replace an original PowerPoint slide with its picture, Shara2e7 offers **Save a copy**. The original stays intact. In a flattened copy, you cannot edit the pictured objects or follow their links.

## Follow a link

- While you edit, hold <kbd>Ctrl</kbd> and click the link.
- In a presentation that is open for reading only, click the link.

A web or mail link opens only after you check the address and click **Open in browser**. A link to another slide goes to that slide.

## If the file does not open

An empty window opens and a line names the file. Check that the file is a `.pptx`, `.ppt`, `.pptm`, `.ppsx`, `.potx`, `.odp` or `.otp` presentation, and that it is not damaged. See [A file does not open](11-fix-problems.md#a-file-does-not-open).

## Close a presentation

Click **Close** in the title bar.

- With no changes, the window closes at once. Nothing is saved and nothing is asked.
- With unsaved changes, Shara2e7 asks whether to save them first. Click **Save** to save and close, **Keep editing** to stay, or **Discard changes** to close without saving. See [Save and export](07-save-and-export.md).

## Shows and templates

A PowerPoint Show (`.ppsx`) starts playing when opened. Press <kbd>Esc</kbd> to edit it, then <kbd>F5</kbd> to play it again.

A PowerPoint template (`.potx`) or OpenDocument template (`.otp`) opens as an untitled presentation. Press <kbd>Ctrl+S</kbd> to choose a new name. To replace a PowerPoint template, explicitly choose its `.potx` path in **Save as** and confirm replacement.

## PowerPoint 97–2003

Press <kbd>Ctrl+O</kbd> and choose a `.ppt` file. Check the text, pictures, tables and speaker notes. Master artwork becomes slide objects. Complex shapes and text formatting may look different. Arabic text can come from Unicode or older Windows Arabic fonts.

Press <kbd>Ctrl+S</kbd> and choose a new `.pptx` name. Shara2e7 keeps the original `.ppt` unchanged.

## Passwords and final presentations

When prompted for a password to open a file, enter it and press <kbd>Enter</kbd>. Press <kbd>Esc</kbd> to cancel. The password stays in effect when you save a PowerPoint copy.

To set or change it, choose **File** then **Protect presentation**. Type the new password twice, choose **Apply** and save as `.pptx`. To remove it, select **Remove password to open** and save again. Keep the password somewhere safe. Automatic recovery pauses for encrypted presentations.

Select **Mark as final on save** to open the presentation for reading. To edit a final or read-only presentation, choose **Protect presentation** then **Enable editing**. A password to modify the file may be required. To clear the final mark, open **Protect presentation** again, clear the checkbox and save.

## Compare presentations

Choose **File** then **Compare presentations**. Enter the path of another `.pptx`, `.odp` or `.ppt`. Select **Ignore Arabic vowel marks** to skip differences in tashkeel. Choose **Compare**.

Use <kbd>↑</kbd> or <kbd>↓</kbd> to review slides, objects, text, notes and slide properties. **Accept** applies the proposed change. **Reject** keeps the current version. Use **Undo** or **Redo** to revisit a decision. Press <kbd>Esc</kbd> to finish. Remaining proposals are discarded. Save as `.pptx` to share the result without review data.
