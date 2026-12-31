# Save and Save As

## Save over the open file

Press <kbd>Ctrl+S</kbd>, click **Save** in the title bar, or click **File** and then **Save**.

- The new file is written in full beside the old one and checked, then it takes the place of the old one. If saving fails, the old file stays as it was.
- If another program changes the file at the very moment of the save, its version is kept beside the file. A notice gives its name.
- For Word files, only changed paragraphs are rewritten. For OpenDocument, Nosos keeps other package files and updates the original XML for compatible text edits. Changing structure or formatting may rebuild the content and lose unsupported fields. An object that Nosos does not draw is kept, or the save is refused.
- Nothing is written when there is nothing to save.

This works for Word (`.docx` and `.docm`), OpenDocument Text (`.odt` and `.fodt`), Markdown (`.md`), plain text (`.txt`) and Rich Text Format (`.rtf`). A file is saved in its own format: Nosos never turns an `.odt` or an `.md` file into a Word file on its own.

In a Markdown file, the parts you did not change are written back exactly as they were.

## When Save asks for a new name

<kbd>Ctrl+S</kbd> opens **Save as** instead when:

- the document is new and has no file;
- the file extension does not match its contents,
- the file is read-only for you, or it is a temporary copy, such as a mail attachment;
- the file changed on disk since you opened it. Nosos tells you, so that neither version is lost;
- the file is open in another program. Close it there and try again, or save under a new name;
- the file has more than one name on the disk (a hard link), or properties that a save cannot keep.

## Save As

1. Press <kbd>Ctrl+Shift+S</kbd> or <kbd>F12</kbd>, click **File** and then **Save as…**, or click **Save as** in the **More** row.
2. Your system's own window opens and suggests a name. For a new document it is `Untitled` in your Documents folder, in the [format you chose for new documents](08-settings-and-themes.md#format-of-new-documents). For an open file it is the same name with `-edited` added, beside the file. For a temporary copy, such as a mail attachment, it is in your Documents folder.
3. Choose the format in the file type list, or end the name with it, such as `.odt` or `.md`. The format of the open document comes first. Press <kbd>Enter</kbd> to save.

When converting from Word, keep the original if you need macros, floating drawings, custom numbering, or different page layouts and headers across sections. Nosos writes a single page layout and puts pictures in line with the text. Save a copy and check it in LibreOffice before replacing an important document. Tracked changes to text and paragraphs, comments with their replies, footnotes and endnotes go with it, in both directions. A conversion that would lose a tracked change, such as an added table row, or an object that Nosos does not draw, such as some charts, is refused.

If there is already a file with that name, the system asks before it is replaced. **Cancel** changes nothing.

On a Linux desktop that has no such window, Nosos asks for the path instead. There, it never replaces a file that already exists: enter another name.

After **Save as**, the new file is the one you are editing. <kbd>Ctrl+S</kbd> saves over it from then on.

## What each format keeps

| Format | Use it for | What it keeps |
|---|---|---|
| `.docx` | Word | Everything Nosos can edit |
| `.odt` | LibreOffice and other office apps | Text, styles, lists, tables, pictures, headers and footers |
| `.fodt` | The same as `.odt`, in one XML file for version control | The same as `.odt` |
| `.ott` | A template for new OpenDocument texts | The same as `.odt` |
| `.md` | Notes, web sites and code projects | Headings, bold, italic and struck text, lists, tasks, quotes, code, tables, links and pictures |
| `.txt` | Text for any app | The words only |

When you save a document as `.md` or `.txt`, a notice says what the file does not keep. The window still shows everything until you close it, so you can save a `.docx` or `.odt` copy as well. A document with a password or limits on editing can only be saved as a Word file.

An `.ott` template opens as a new document. To change the template itself, save the new document over it with **Save as**.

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

## Save rich text or a reusable template

Press <kbd>Ctrl+Shift+S</kbd> or <kbd>F12</kbd>. Press <kbd>Tab</kbd> to reach the file type list, use the arrow keys to choose **Rich Text Format**, **Word template** or **Word macro-enabled template**, then enter a name and press <kbd>Enter</kbd>. You can also type the extension in the file name field.

- Use `.rtf` for formatted paragraphs, numbered and bulleted lists, simple tables and PNG or JPEG pictures. Nosos writes Arabic as Unicode. Saving as RTF in Nosos leaves out headers, fields, notes, comments, tracked changes, drawings, equations and some other things. If your document has any of them, or if they are in the `.rtf` file you opened, a box names them before anything is written. **Cancel** leaves every file as it was, and **Save anyway** writes the file without them. Keep a `.docx` copy of such a document, or a `.docm` copy if it has macros. If you opened an `.rtf` file that has such things, keep that file too: Nosos does not read them from it. For an open `.rtf` file, Nosos asks again only when there is something else to lose.
- Use .dotx for a template without macros or .dotm to keep a VBA project. To update a template, open it, edit the new document and use Save As to select the original template and confirm replacement. Choose a different name to keep both.

## Save an OpenDocument file as Word

Press <kbd>Ctrl+Shift+S</kbd> or <kbd>F12</kbd>, choose Word (.docx), enter a new name and press <kbd>Enter</kbd>. Reopen the copy and use the arrow keys to read the contents list with a screen reader.

Contents lists and indexes keep their saved entries, links and page numbers as ordinary text. The numbers do not update when pages move. Check them after editing. Arabic entries keep their direction, digits and tab stops. Named styles, headings, lists, tables, embedded pictures and the default header and footer carry over. If Nosos reports missing content or an unsupported object, keep the original ODT.

## Protect a Word document

Press <kbd>Alt+F9</kbd> to check protection and signature status. Enter a password and choose **Set password**, then save. Use **Remove password** and save to stop encrypting the file. Keep the password somewhere safe. Nosos cannot recover it.

When opening an encrypted file, type the password and press <kbd>Enter</kbd>. Press <kbd>Esc</kbd> to cancel. Saving keeps the password. Automatic recovery is off while encrypted. Save regularly. Remove the password before exporting to a different format.

Choose **Read only**, **Comments only**, **Forms only** or **Tracked changes** and save. These editing limits do not encrypt the file. **Allow editing** removes a simple limit. In **Comments only**, press <kbd>Alt+F9</kbd> and choose **Add comment** to comment on the first paragraph. Save and reopen to see comments and resume recovery after changing limits. Use Word for password-locked limits. In forms, select text within one editable field and type its replacement.

Nosos warns before a change removes a digital signature. Windows checks signed content against the embedded certificate when available. A valid signature alone does not establish the signer’s identity. On macOS and Linux, or when verification is unavailable, check the signature in Word. Changing the editing limit also removes signatures on save.

## Fill a Word form

Press <kbd>Alt+F9</kbd> or click **Protect document**, then choose **Fill forms and insert fields**. Pick the field by number and title. Its hint appears below the list. Use <kbd>Tab</kbd> to move, arrow keys to choose a list item or change a date, and <kbd>Space</kbd> to toggle a checkbox. Choose **Apply answer** for each field, then save with <kbd>Ctrl+S</kbd>.

Choose **Gregorian calendar** or enter year, month and day in that order. For a Hijri date, select **Civil Hijri** and enter all three Hijri numbers. The civil calendar can differ from local moon sightings. Nosos saves the equivalent Gregorian date. Legacy Word checkboxes, lists and date fields appear alongside modern controls.

To add a field, choose its type under **Insert at end of document**, enter a title and hint, and separate list choices with a vertical bar, for example `Yes|No`. Choose **Insert**. Add all fields before turning on **Forms only**. Save as DOCX to keep the controls. ODT does not support this workflow here.

Nosos supports simple indexed XML element bindings. If an answer cannot be saved because its binding is unsupported, fill that field in Word.

## Document properties and privacy

Press <kbd>Alt+Q</kbd> and choose **Document properties**. Use <kbd>Tab</kbd> to review the title, author, subject, keywords, comments, company and manager. Enter each custom property on a separate line, for example Project=Atlas. Choose **Apply** and save in DOCX or ODT. The author here is separate from your name for tracked changes.

Before sharing, choose **Remove personal details**. This clears the author, last editor, company, manager, revision, editing time and all custom properties. Check the remaining title, subject, comments and document text yourself, including comments in the margin and tracked changes. Press <kbd>Ctrl+Z</kbd> to undo, or use **Save as** to share a separate copy.

## Keep or remove macros and add-ins

A notice appears when a file contains VBA, OpenDocument scripts or Office add-ins. Nosos keeps them when you save in the original format and never runs them. Save a Word document with VBA as `.docm`. A `.dotm` template opens as a new document.

To share a copy, choose **Save Copy Without Macros** in the notice, or press <kbd>Alt+Q</kbd> and search for the command. Choose a new `.docx` name. The copy contains your edits and excludes macros and web add-ins. The original stays open. Other embedded files can still be present.

Nosos deliberately avoids programmable document macros and Office.js add-ins. This keeps editing predictable offline and prevents a file from running code. For recurring work use a template, a reusable block of text or a [quick macro](03-write-and-format.md#repeat-steps-with-a-quick-macro). A quick macro only repeats formatting and text changes you made yourself. It is not in the document and cannot run code.
