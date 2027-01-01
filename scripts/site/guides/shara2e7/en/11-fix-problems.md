# Fix problems

## Update Shara2e7

Shara2e7 looks for a new version by itself. You can also check at any time.

1. Press <kbd>Ctrl+K</kbd> and run **Check for updates**.
2. When a new version is ready, a bar under the title bar says **Version x.y.z is available.** Click **Update now**.
3. Nothing is installed until you choose it. Each update is checked against the publisher's signature before it runs.

- With unsaved changes in any window, Shara2e7 asks whether to save first. **Cancel update** in any window keeps them all open.
- If a number you typed can't be used, the update stops and the number stays in its field. Correct it, then update again. If you typed it in an open menu, the menu closes: open it and type the number again.
- While the check runs, click **Cancel** in the bar to stop it.
- While the update installs, you cannot edit.
- To close the bar, click **Dismiss update notice**.

### Your presentations after an update

Shara2e7 closes all its windows to update. Then it opens every saved presentation again, at the same slide, zoom and position. This works when you update from version 0.1.16 or later.

- Changes you chose not to save are lost. The presentation comes back as you last saved it.
- A new presentation that you never saved does not come back.
- If you moved or deleted a file in the meantime, a line says **Could not open “name”, which was open before the update.** Open it from its new place.

## Remove Shara2e7

- On Windows, open **Settings**, then **Apps**, then **Installed apps**. Choose Shara2e7 and uninstall it. Your presentations are not touched.
- To delete the app's data too, tick **Delete my data** in the window that opens, then click **Uninstall Shara2e7**. This deletes the whole data folder and everything in it, such as the list of recent files and the copies of unsaved work. The language, the theme and the dark page stay, because the other Maktab apps use them too. The words in your dictionary stay as well. It is off unless you tick it. The window shows the folder. You cannot undo this.
- The other version that an interrupted save leaves is in the same folder as your presentation, not in the data folder. It is not deleted.
- Keep your presentations outside the program folder.

## A file does not open

An empty window opens, and a line says **Could not open “name”.** Check these things:

- The file is still there, and it is a `.pptx`, `.ppt`, `.pptm`, `.ppsx`, `.potx`, `.odp` or `.otp` presentation.
- For an encrypted `.pptx`, check the password and keyboard language. Encrypted binary `.ppt` files are unsupported.
- It is not damaged, and it is under 32 MB without its video and sound.
- It has no more than 2,048 slides.

## A presentation opens for reading only

A line says why:

- **The presentation is still loading. Try again in a moment.** Wait until the status bar stops saying **Preparing for editing…**.
- **Part of this presentation could not be read.**
- **The editor does not support the size or contents of this presentation.** The file has more content than the editor holds.

You can still read and show the slides. To edit, make the file smaller, or use the program that made it. See [Open a presentation](02-open-a-presentation.md#if-the-slides-cannot-be-edited).

## Something is missing in the saved file

To keep macros, open the original `.pptm` and press <kbd>Ctrl+S</kbd>. A `.pptx` copy omits macros. Editing a signed file removes its digital signature.

## The fonts look different

A line says **Fonts not on this computer** and names them. Shara2e7 shows a similar font instead, so lines can break in other places. The file keeps the names: on a computer that has the fonts, the presentation looks as it should.

- To see the right fonts, install them, then open Shara2e7 again. On Windows, Shara2e7 also finds the fonts that Office has downloaded for you, such as Aptos.
- To hide the line, click **Dismiss**.
- Calibri, Cambria, Arial, Times New Roman and Courier New are never in the line. When one is not installed, Shara2e7 uses its own font. Its Latin letters have the same width.
- Shara2e7 can load about 30 installed fonts, bold and italic ones included, and no very large file. A font after that is shown with a similar one, and the line does not name it, because the font is on your computer.
- For a moment after you open the first presentation, the slide can show with similar fonts. It changes by itself when your fonts are read.

## A slide does not show

A line says **Unable to preview this slide**. Shara2e7 could not draw that slide. Your file is not changed. See [What is not supported yet](10-not-supported-yet.md).

## Shara2e7 does not save

- **Save failed. Choose an unused .pptx, .ppsx, .potx or .odp path and check write access.** The name is taken, a copy got the name of the open file, the extension is unsupported, or you cannot write in that folder. Type another path.
- **Could not save there.** The file is open in another program, a copy got the name of the open file, or you cannot write in that folder. Close the other program, or choose another name or folder.
- **Could not save. Check that the file is still there and writable. Close it in other programs or save a copy.** The open file could not be replaced. Your changes are still in the window.
- **Cannot save inside the application installation folder because updates replace it.** Choose your Documents folder or another one.
- **The presentation is still loading.** Wait a moment, then press <kbd>Ctrl+S</kbd> again.

See [Save and export](07-save-and-export.md).

## The show does not start

**Presentation failed. Check that a slide is visible.** means that every slide is hidden. Show one slide. See [Edit slides](03-edit-slides.md#hide-a-slide-in-the-show).

## A link does not open

- While you edit, hold <kbd>Ctrl</kbd> and click the link.
- Check the address before confirming. For a relative link, save the presentation first and check that the document or image is still in its folder. Scripts and executable files cannot open.

## A clip will not play

Without other tools, Shara2e7 reads the length and size of MP4, WebM, WAV and GIF files, and plays WAV sound and GIF pictures. Other clips stay in the presentation with their poster, and the status line says what is missing. To play them, install FFmpeg and check that ffprobe, ffmpeg and ffplay are available on the system path. Shara2e7 never downloads software or streams a clip. Check the file in a local player, confirm the end is after the start and try a shorter clip. If the picture moves silently, check mute, volume and the sound output device.
