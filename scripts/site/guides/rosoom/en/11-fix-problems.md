# Fixing problems

## Update Rosoom

Rosoom looks for updates by itself. When one is ready, a bar under the title bar offers **Update now**.

- To look for an update yourself, run **Check for updates** from the command field, or open **About Rosoom** and choose **Check for updates**.
- Nothing is installed until you choose it.
- The update covers every open Rosoom window. If a diagram has unsaved changes, Rosoom asks whether to save them before updating. Choose **Save** or **Discard changes** to go on, or **Cancel update** to keep every window open.
- After the update, each saved diagram opens again on the same page, with the same zoom. If a file was moved or deleted in the meantime, Rosoom names it and opens the others.

If the update fails, the bar says **Update failed.** Choose **Try again**.

## Remove Rosoom

On Windows, open **Settings** > **Apps** > **Installed apps**, choose Rosoom and uninstall it. Your drawings stay where you saved them.

The cloud icon sets you added, the style you copied last and the copies of unsaved work also stay on your computer. To delete them too, tick **Delete my data** in the window that opens when you uninstall. It is off at first. It deletes the whole folder `%LOCALAPPDATA%\Rosoom` and everything in it, and you cannot undo that. The language, the theme and the dark page stay, because they belong to all Maktab apps that use the shared Settings.

## The app warns before it opens

On macOS, the system may warn before the first launch. The archive is not signed for macOS.

## A file does not open

Rosoom says: “Could not open ‘name’. The current diagram is unchanged.”

- Check that the file is a `.drawio`, `.dio`, `.xml`, `.svg`, `.png`, `.vsdx` or `.odg` file.
- A file larger than 80 MB is not opened.
- A damaged file is not opened.

## A file opens view only

The line at the top says: “View only: this diagram has parts Rosoom cannot edit.” You can look, zoom, search and change page.

You can edit a draw.io page with 20,000 shapes and add more. The limit is 24,000 shapes, connectors and extra layers combined. Connector labels stored as separate cells also count. Long labels, complex artwork or many pages can reach a file limit sooner. Split the drawing into smaller files in draw.io if needed.

Locked, hidden and folded shapes leave the rest of the page editable. See [Select, copy and align](05-select-copy-and-align.md). Connector decorations can stay in the file even when Rosoom cannot display them. Use draw.io to edit those decorations.

For another file type, open it in draw.io, if draw.io can open it, and save it as `.drawio`.

## A page does not show

The message **Could not display the selected page.** means that the page could not be drawn. The page you were on stays on screen.

## A drawing looks unfinished

The status bar says **Partial preview: this drawing is very complex.** Rosoom shows what it could draw of a very complex view-only drawing.

## A part of a Visio drawing is missing

The status bar starts with **Not shown:** and lists what this page leaves out, such as pictures in EMF format or objects of other programs. One or two parts are named, more are counted. The rest of the page is shown. A page with more than 32 MB of data is left out and named too.

- To see everything, open the file in Visio.
- If **theme colors** are missing, the file names a theme that is not in it, and the shapes are white. Save the file again in Visio.
- If a picture is missing, replace it in Visio with a PNG or JPEG picture and save the file again.

## A save or export is refused

The message is: “Could not complete the action. Check the values or choose a new filename.”

- If a file with that name is already there, choose another name. **Save as** and **Export** never replace a file.
- Rosoom does not save inside its own program folder. Choose a folder such as Documents.
- An SVG or PNG path works in **Export** only, not in **Save as**.
- Check that the folder exists and that you may write in it.

## Nothing helps

When you report a problem, add the version of Rosoom and the file type. To copy the version, open **About Rosoom** from the command field and choose **Copy version**.
