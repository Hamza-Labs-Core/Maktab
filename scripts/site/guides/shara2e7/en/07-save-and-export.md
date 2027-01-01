# Save and export

Shara2e7 saves PowerPoint (`.pptx`, `.pptm`, `.ppsx`, `.potx`) and OpenDocument presentations (`.odp`). When a save would lose part of the file you opened, Shara2e7 names it first. See [What a saved file loses](07-save-and-export.md#what-a-saved-file-loses).

## Save

Press <kbd>Ctrl+S</kbd>, or click **Save** in the title bar. Shara2e7 writes to the open file. It writes the new version beside the file, checks it, and only then puts it in place of the old one.

Correct a word and press <kbd>Ctrl+S</kbd>. The file keeps the other objects and slides, document properties, custom XML, custom shows, embedded fonts and unfamiliar parts. Arabic text keeps its right-to-left direction. In a warning, use <kbd>Tab</kbd> to move between choices, <kbd>Enter</kbd> to choose or <kbd>Esc</kbd> to cancel.

For a new presentation, choose a location with **Save as**. <kbd>Ctrl+S</kbd> saves an opened OpenDocument presentation in its original format.

A question opens first in these cases:

- **The file would lose something.** The question lists it, with the slides it is on.
- **Another program changed the file after you opened it.** Replacing the file discards those changes.

**Save a copy** keeps the file and asks for a new name. **Replace anyway** writes over the file. **Cancel** goes back.

If the file cannot be replaced, a message says why. It can be read-only, open in another program or have more than one name on the disk. Save a copy instead.

## Save as

1. Press <kbd>Ctrl+Shift+S</kbd> or <kbd>F12</kbd>, or click **File** and then **Save as**.
2. The window of your system for saving files appears. It suggests the name and folder of the open file. For a new presentation, it suggests `Presentation.pptx` in the folder you used last.
3. Choose the name and folder, then save.

Choose **PowerPoint Show** and end the name in `.ppsx` to start playback on open. Choose **PowerPoint Template** and end the name in `.potx` to reuse the slides as a starting point. Both copies omit macros. If you see a macro warning, press <kbd>Esc</kbd> and save the original `.pptm` with <kbd>Ctrl+S</kbd> to keep them.

For LibreOffice Impress, choose **OpenDocument Presentation** and use a name ending in `.odp`. Review the list of features that may be lost, such as animations or picture effects. SmartArt becomes ordinary shapes. Press <kbd>Escape</kbd> to cancel or confirm to save. Arabic paragraphs keep their right-to-left direction.

After a save, the name in the title bar is the name of the new file, and <kbd>Ctrl+S</kbd> saves there.

Some Linux desktops have no such window. There, a box asks for the path. Type a name that ends in `.pptx`, `.ppsx`, `.potx` or `.odp` and is not taken yet: the box never replaces a file.

## If a save was cut short

If the computer stops in the middle of a save, the file on the disk stays whole. The next time you open it, Shara2e7 tells you about the other version beside it, once. Click **Open it**, **Delete it** or **Keep it**.

## Export a copy

1. Click **Export** in the toolbar, or click **File** and then **Export a .pptx copy**.
2. Choose the name and folder in the window of your system. The copy needs a name other than that of the open file.

Export writes a copy of the presentation as it is now. The presentation keeps its unsaved changes, and its name does not change.

## Save slides as pictures

1. Choose **File** then **Save slides as pictures…** or press <kbd>Ctrl+Shift+E</kbd>.
2. Choose **Current slide**, **Chosen slides** or **All slides**. Chosen slides starts with your selection. Edit the numbers to use a range such as `1, 3-5`. All slides includes hidden slides.
3. Choose PNG, JPEG or SVG. Enter the long edge in pixels from 1 to 4096. The other edge follows the slide proportions. A widescreen slide at 1920 gives 1920 × 1080 pixels. Use 3840 for 4K.
4. To add the Arabic or English title after each slide number, check **Include slide titles in filenames**. Unsupported characters are removed. Slides without titles keep their numbers.
5. Enter the full path of an existing folder and choose **Save pictures**. Use another folder if a name is already taken. No files are replaced.

SVG keeps shapes and lettering as outlines. If a slide cannot be drawn fully as vectors, the SVG contains a PNG of the slide.

To paste the current slide into an email or document, choose **File** then **Copy slide as picture** or clear the object selection and press <kbd>Ctrl+Shift+C</kbd>. Paste in the other app. The longer edge of the copy is 1920 pixels.

## Print or save as PDF

1. Press <kbd>Ctrl+P</kbd>, click **Print** in the toolbar, or click **File** and then **Print…** or **Save as PDF…**.
2. Look at the pages. They are the pages that will come out.
3. Under **Print**, choose what goes on the paper: slides, notes pages or handouts.
4. Choose the printer, copies, pages, paper, scale, sides and color. To print only the slide you see, choose **Current slide** under **Slides**.
5. Click **Print**, or click **Save as PDF** and choose a name.

Under **Pages**, write the numbers of slides, such as `2-4, 6`. This is so for notes pages and handouts too, and the numbers printed on them are those of the slides.

Hidden slides are left out, on paper and in a PDF. To include them, turn on **Print 3 hidden slides**, which names how many there are.

At **Actual size**, or with a large percentage, a slide can be larger than the paper. The window then says that its edges are cut off.

What goes on the paper:

- **Slides**: one slide on each page.
- **Notes pages**: the slide with your notes below it. Long notes continue on the next page.
- **Handouts**: 2, 3, 4, 6 or 9 slides on each page. With 3 slides there are lines to write on.

Under **Handout direction**, choose **Left to right** or **Right to left**. **Automatic** starts on the right for mostly Arabic slides and on the left otherwise. With three slides, the writing lines switch sides too.

Printing and PDF export update slide number fields and use today’s date and the current time for automatic date and time fields. Fixed text stays as typed.

**Save as PDF…** makes pages as large as the slides. **Print…** starts with A4 paper. The PDF keeps the text, so you can search and copy it, in Arabic too. Web and mail links work. A link to another slide opens the sheet containing it, including in handouts and notes pages. Links to slides left out of the PDF are omitted.

Limits of printing:

- A picture that is not in the file is printed as a striped box. The print window tells you when part of a slide could not be drawn. The print window also tells you when embedded objects are skipped because they have no preview picture.
- On Windows, each page goes to the printer as a picture of up to 600 dots per inch. A PDF you save keeps the text as text.
- On macOS and Linux, a print job uses one paper size: that of the first page, or the usual paper of the printer if it does not have that size. A larger page becomes smaller to fit.
- The PDF has no accessibility tags. A screen reader can read its words, but does not learn what is a heading, a list or a table.

You can print a presentation that is open for reading only.

## What a saved file loses

A PowerPoint file keeps what it has. Parts you did not edit are written back as they were: layouts, themes, fonts, charts, SmartArt, video, animations, transitions, comments, sections and the rest. An object you edit keeps the rest of its look, its links and its animation. When you delete an object, its own steps leave the animation, and so do the steps that start with a click on it. Slides you move or copy keep their transition, animations and timings. In speaker notes, bold words, lists, links and line breaks stay in the file when you edit the notes. A whole line that you move takes them along. Text keeps the names of its fonts for Latin, Arabic and East Asian letters, also when this computer does not have them.

A star below the slide number marks a transition, animation or automatic advance. Use <kbd>Page Up</kbd> and <kbd>Page Down</kbd> to move between slides. The slide status includes “Transition or animation” for screen readers. Switching to Arabic keeps the original direction of each effect. A push from the right still comes from the right. Use Undo to restore a deleted object and its steps, or Redo to remove them again.

When a slide has comments, the status bar shows their count, including replies and resolved comments. A screen reader can read the count. Choose **Comments** or a numbered pin to read the discussion. A check mark means the thread is resolved.

To comment on an object, select it first. Press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> or choose **New** in the drawer. Change the reviewer name above the message if needed. Type your comment and press <kbd>Ctrl</kbd>+<kbd>Enter</kbd>. The pin appears at the upper right of the selection. With nothing selected, it appears near the top of the slide.

Use **Next** and **Previous** to move between discussions across slides. Choose **Reply** to answer, **Edit** to change a message, or **Resolve** to mark the discussion as finished. **Reopen** keeps the replies. **Delete reply** removes one message. **Delete thread** removes the original comment and all its replies. Undo and redo work for each of these changes.

New discussions use modern PowerPoint comments. Replying to or resolving a classic discussion converts that thread to the modern format. OpenDocument stores each message as an annotation, with its replies and resolved state in an extension of the format that comes from LibreOffice Writer. LibreOffice Impress shows each message as a comment of its own, in order, and does not show which ones are replies or resolved. Other applications may do the same. Shara2e7 reads both again.

Saving keeps both older and threaded PowerPoint comments, including Arabic text and names, dates, times, positions and resolution status. Moving a slide moves its comments. Deleting the slide removes them. Undo restores both the slide and its comments. A slide you copy in the same presentation gets its own copy of them. When you delete an object that has a comment, the comment stays on the slide. When you change the words a comment is about, the comment stays on their object.

These are lost:

- **Macros in a .pptx, .ppsx, .potx or .odp copy.** Press <kbd>Ctrl+S</kbd> in the original `.pptm` to keep them. Shara2e7 does not run them.
- **A digital signature.** It is only good for the file as it was.
- **Animations of some edited paragraphs.** An animation stays with its paragraph when you add, delete or move other lines. When you join or replace paragraphs and Shara2e7 cannot tell which text the animation was for, it takes the animation away.
- **The animation of a group you take apart, and of steps that start with a click on an object you delete.** The objects stay, without that animation.
- **The animation of an object you cut or copy and paste on another slide.** The object comes without it. An object you cut and paste on the same slide keeps its animation.
- **A slide number, date or link whose text you replace together with the words around it.** It becomes ordinary text. A slide number or date also does when you change only its own text. In the speaker notes, a link also does when you type other words over all of its text. Size, font and color can change without that.
- **Comments, and some links, of slides you paste into another presentation.** Slides pasted together keep their links to each other. A link to a slide that was not pasted is taken away. A slide you cut and paste in the same presentation keeps everything, unless you paste it with the design of another slide. A slide you copy and paste with the design of another slide comes without its comments.
- **The colors of some tables you paste from another presentation.** A table brings its style along. PowerPoint does not always write its own ready-made styles into the file, though, and such a table gets the colors of the presentation you paste it into. Colors you gave to single cells stay. A picture that belongs to the style and fills the space behind the table does not come along, and Shara2e7 tells you before it saves.
- **SmartArt of a kind that cannot be edited, or a 3D model, embedded file or chart that you delete.** The editor cannot make it again, so Shara2e7 names it before it saves. The others stay as they were.
- **Some "show slides 3 to 9" settings.** The show goes on to have the same slides when you add, delete or move slides. This is lost only when one range can no longer say which slides those are.
- **Slides that opened as pictures.** If a save would replace the original slide with a picture, choose **Save a copy** or **Cancel**. See [Slides that open as pictures](02-open-a-presentation.md#slides-that-open-as-pictures).

An OpenDocument file also keeps the objects you did not edit, in their place between the others. An embedded spreadsheet, a 3D scene or a drawing shown only as a picture becomes a picture when you change it, and Shara2e7 says so first. A flat OpenDocument file (`.fodp`) has no place for sound and video clips. Only their pictures stay, and Shara2e7 says that first too.

An OpenDocument copy of a PowerPoint file has its master slides and layouts, with their groups, tables and charts. When one of these can't stay whole, Shara2e7 says so first. LibreOffice Impress shows them as drawings.

A PowerPoint file that is built in an unusual way, such as one saved as "Strict Open XML Presentation", or an OpenDocument file converted to PowerPoint, loses more: its design and animations, for example.

When something is lost, Shara2e7 says so before it saves or exports, with the slides it is on. Keep the original file if you need any of it.

## What Shara2e7 refuses

- **The Shara2e7 program folder.** Updates replace that folder. Choose your Documents folder or another one.
- **A presentation that is still loading.** Wait a moment, then try again.
- **A presentation that is open for reading only.**

## Get unsaved work back

While you work, Shara2e7 keeps a copy of what is not saved yet. It makes the copy when you pause for a few seconds, and at once when the computer shuts down or restarts, or when you sign out, in case you shut down without an answer to its question. A number you are still typing in the inspector is in the copy too.

The next time you start Shara2e7 without a file, or open the same file, it says **Unsaved work was found**, with the name of the file, the age of the copy and the folder of the file.

- **Restore** shows the work again as unsaved changes. Your file stays as it is until you save. If another program changed the file in the meantime, Shara2e7 asks before it replaces it.
- **Later** keeps the copy. Shara2e7 asks again the next time.
- **Delete the copy** removes it for good.

If the copy does not have everything that was in the presentation, the question names what is missing. A copy from a newer version of Shara2e7 stays as it is, and Shara2e7 tells you to update.

Shara2e7 deletes the copy when you save, or when you choose **Discard changes**. The copies are on your computer only, in the `recovery` folder inside the data folder of the app. On Linux that is `~/.local/state/Shara2e7`. They do not replace saving: work from the last few seconds before a power cut can be missing.

## Close with unsaved changes

Shara2e7 asks whether to save your changes before the window closes.

- **Save** saves the presentation, and then the window closes. A new presentation gets a name first, and you see what the file would lose, as with <kbd>Ctrl+S</kbd>. If you cancel the save, or it fails, the window stays open with your changes.
- **Keep editing**, <kbd>Esc</kbd> or a click beside the question goes back to the presentation.
- **Discard changes** closes the window without saving.

A number that you typed without <kbd>Enter</kbd>, in a menu or in the inspector, and a color that you picked but did not apply go into the presentation first, so the question counts them and says so. If one cannot be used, the window stays open and says why.

On a Mac, **Quit Shara2e7** (<kbd>Cmd+Q</kbd>) and **Quit** in the Dock ask the same question.

When the computer shuts down or restarts, or when you sign out, Shara2e7 asks about unsaved changes as it does when you close it, on Windows and on a Mac. An installer that closes open apps on Windows waits for the same question. A print job or a save that is still running holds up the shutdown too. Otherwise nothing is held up.

- On Windows, the shutdown screen says that Shara2e7 has unsaved changes. Choose Cancel there to get to the question. If you choose “Shut down anyway” instead, Shara2e7 closes without an answer and offers a copy of your work the next time.
- A Mac stops the shutdown. Answer the question, then shut down again.

On Linux there is no question at a shutdown, only the copy of your work that comes back the next time.

## Send a video or animated GIF

Choose **File** and **Save as MP4 video…** or **Save as animated GIF…**. You can also press <kbd>Ctrl+K</kbd> and search for the format. Choose a new file name. Wait for the export message before closing the presentation.

The selected show plays once in the video and loops in the GIF. Timed slides use their saved durations. Other slides last five seconds, or longer for audio in a video. Click animations are spaced across the slide, and triggered ones follow them. A recorded audience clip takes the place of the slide during playback. Subtitles appear in both formats.

MP4 uses Motion JPEG and uncompressed mono audio. Use a player that supports both. GIF is silent. You can export slides and WAV narration offline. Sounds keep their trim and volume. Video clips show their poster. To include compressed audio from another presentation, such as MP3 or AAC, install FFmpeg locally.

## Save a presentation with media

PowerPoint and OpenDocument files include the clip, poster and caption track. You can move the presentation without carrying the original files. Trimming keeps the full recording in the file, including the parts you skip. Use a separate edited recording to remove private material.

Save as PPTX for PowerPoint playback settings and bookmarks. Shara2e7 saves SRT as WebVTT and reads its embedded track when you reopen the file. Other players may ignore the caption track or some OpenDocument settings. Print, PDF and still pictures show the poster.
