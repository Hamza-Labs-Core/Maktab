# What is not supported yet

These things do not work in this version of Nosos.

## Files

- **Save an OpenDocument file that holds some pictures, headers or footers as a Word file.** Nosos says so, and offers a copy that has all of your text and names what it lacks. You can also save the text with **Export** as `.md`, `.html` or `.txt`.
- **Files over 64 MB.** They do not open.
- **More than 10,000 pages.** A longer document opens for reading only, or not at all.

## Text

- **Replace in notes and comments.** The search finds text there. Replace leaves it as it is.
- **Moving every tracked change between Word and OpenDocument.** Changes to table rows and cells, numbering, page setup, headers and footers, and text that was moved, stay only in the file they came in. So does deleted text that runs over several paragraphs in an OpenDocument file, or that holds a picture, a note or a field. Accept or reject them in the original first.
- **Other proofing languages.** Spelling, basic grammar and the small offline thesaurus cover English and Arabic. Other language tags are kept in the document.
- **Equations in an OpenDocument file.** An equation written in Nosos needs a Word file. Save as `.docx`.
- **Content controls in an OpenDocument file.** Their text stays and becomes ordinary text.
- **Editing linked charts.** Keep their original workbook and use Word to change its data.

## Tables and objects

- **Merging or splitting cells, and changing their width.** Merged cells in a file are kept.
- **Text of several cells at once, a part of each.** Dragging from one cell to another selects whole cells. A selection of text stays in one paragraph of a cell.

## Page

- **Complex layouts.** Some grouped drawings and SmartArt layouts are read-only. Without a saved drawing, SmartArt may look different.
- **Part of a page may be missing.** A very complex page can reach a drawing limit. A line says **Part of a page in view couldn't be shown**.

## Other

- **Changing SmartArt layout.** Only node text can be edited when the data and drawing agree.
- **Accessibility tags in a PDF.** A PDF made from the print window has none.
