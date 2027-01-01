# Not supported yet

Rosoom does not have these features in this version.

- **Save directly in legacy binary Visio or third-party formats.** Imported `.vsd`, `.vstx`, `.vstm`, Excalidraw, GraphML, Gliffy, Lucidchart and Miro diagrams are saved as a new file without modifying the original. PNG, JPEG, WebP and interactive HTML are for export.
- **Keep everything in Mermaid or Graphviz text.** The text has no pictures, data, comments or layers, and not every detail of the look. Save as `.drawio` or `.odg` to keep everything. See [Open and save](02-open-and-save.md).
- **Run third-party plug-ins, scripts or macros.** Rosoom never executes draw.io JavaScript plug-ins, `<script>` tags, Visio VBA macros or OpenDocument Basic macros, shows a notice when they are present, and keeps plug-ins and Visio VBA streams untouched in the file when you save. See [Plug-ins, macros and safe automation](02-open-and-save.md#plug-ins-macros-and-safe-automation).
- **Import vendor-only embeds from whiteboard tools.** Web embeds, hosted videos and proprietary smart tables in Excalidraw, Gliffy, Lucidchart or Miro exports are skipped and listed when you open the file.
- **Edit or save a view-only drawing.** SVG files without an embedded diagram and some `.drawio` files open for viewing. See [A file opens view only](11-fix-problems.md#a-file-opens-view-only).
- **Show everything in a Visio or OpenDocument drawing.** Square gradients and some arrowheads look simpler than in Visio or LibreOffice Draw. Text shows without bullets, indents, spacing between paragraphs, raised or lowered letters, and lines through words. Justified text is not stretched, and text that Visio shows in capitals only by its format appears as it was typed: "ORDER" can show as "Order". A shadow that leans shows as one straight behind the shape. Shadows of text and pictures, shadows inside a shape, and other effects are not shown. Pictures in EMF, WMF or SVM format, external linked pictures, 3D scenes, animations and media, form controls, custom shapes that are calculated by equations, the slant of text, pictures and connectors, objects of other programs, ink and unreadable legacy binary records are omitted and listed in the status bar.
- **Open a file larger than 80 MB, or make more than 64 pages.**
- **Format only a part of a label.** Changes under [Text](04-change-properties.md#text) are for the whole label.
- **Replace text in the diagram.** You can [find](05-select-copy-and-align.md#find-a-shape-or-a-connector) it.
- **Show the date in a form of your own**, such as `%date{dd.mm.yyyy}%`. It stays in the label as it is written.
- **A list of recent files.**
- **Change the words of a very long label with formatting.** Rosoom reads the first 4,096 bytes of its text. The label stays as it is in the file.
- **Format only some words in the label of a connector or in a table cell.** The whole text changes.
- **Checking the spelling of languages other than Arabic and English, and grammar.** Only Arabic and English words are checked.
- **Accessibility tags in a PDF.** A PDF made from the print window has none.
