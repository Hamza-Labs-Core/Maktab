# What is not supported yet

These things do not work in this version of Shara2e7.

## Files

- **Running macros.** Saving in place keeps macros in `.pptm` files. See [What a saved file loses](07-save-and-export.md#what-a-saved-file-loses).
- **Saving in other formats.** New files are `.pptx`, `.ppsx`, `.potx` or `.odp`. Make a PDF from the print window. See [Print or save as PDF](07-save-and-export.md#print-or-save-as-pdf).
- **Files over 32 MB, not counting their video and sound.** They do not open.
- **Presentations with more than 2,048 slides.** They do not open.

## Slides

- **Objects shown as pictures.** You can move or resize the picture, but cannot edit its contents.
- **SmartArt outside the four editable families, and charts without cached data.** You can move, resize, copy and delete them. Hierarchy, List, Process and Cycle diagrams can be edited. See [Edit SmartArt](04-work-with-objects.md#edit-smartart).
- **Online and externally linked media.** Embed a local file instead. One clip plays at a time. Animated GIFs and WAV sound play directly. Other clips show their poster unless local FFmpeg tools are installed.
- **Dashes and arrowheads of lines in OpenDocument files.** Such a line is drawn whole and without ends. In PowerPoint files they are drawn.
- **Complex PowerPoint effects.** Some animations and transitions look simpler during playback. The saved file keeps the original timing until you edit the animation list, with [a few exceptions](07-save-and-export.md#what-a-saved-file-loses).

## Objects

- **A table in a group.**
- **The look of cells you paste from a spreadsheet.** Their text comes without colors, fonts and formulas.

## Text

- **Finding text on a slide that opened as a picture.** The search finds only its notes.
- **Checking the spelling of other languages, and grammar.** Only words in Arabic and English are checked.
- **Lines under misspelled words in the speaker notes, and in a line with the slide number or date.** <kbd>F7</kbd> finds these words.
- **Tab stops in a text box.** Those in the file stay, and you cannot change them.
- **Letters that stand upright one below the other.** Such text stays in the file as it is, and the slide may show it as horizontal text.

- **A picture as the sign of a list, and a color or size only for the sign.** Those in the file stay as they are. The slide does not show such a picture.

## Other

- **Accessibility tags in a PDF.** A PDF made from the print window has none.
