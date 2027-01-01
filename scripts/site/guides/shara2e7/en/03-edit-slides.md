# Edit slides

## Add a slide

- Click **New slide** for a blank slide. It is added after the current slide.
- Click **Slide layout** and choose **Blank**, **Title**, **Title + content** or **Two columns**.
- To use a layout from an opened PowerPoint file, open **Slide layout** and select its name under **Presentation layouts**. Press <kbd>Tab</kbd> to reach the list, use the arrow keys to choose a layout, then <kbd>Tab</kbd> to **Add slide with this layout** and press <kbd>Enter</kbd>. Numbers distinguish layouts with the same name.
- Replace the title and other prompts in place. PowerPoint can still identify the title in Outline View and restore placeholder positions with **Reset Slide**.
- Saving keeps the slide, notes and handout masters, layouts and theme, including right-to-left formatting and Arabic fonts. Changing the theme later in PowerPoint updates linked colours and fonts. A colour or font you set explicitly stays fixed.

## Change the layout of existing slides

Select a slide or several slide thumbnails and open **Slide layout**. Use <kbd>Tab</kbd> to reach **Built-in layouts**, choose a layout with the arrow keys and press <kbd>Enter</kbd> on **Apply layout to selected slides**. To use a layout from the file, choose it under **Presentation layouts** and activate **Apply presentation layout to selection**.

Titles and content move to matching positions. Extra text, pictures, tables and other objects stay on the slide, even with **Blank**. If objects overlap, use <kbd>Tab</kbd> on the canvas to select and move them. Notes and text direction stay with each slide. **Undo** restores all selected slides in one step. **Redo** reapplies the layout.

## Reuse slides from another presentation

Select the slide to insert after. In **File**, choose **Reuse slides with source formatting** to keep the original look or **Reuse slides with current theme** to use the selected slide’s design. You can also press <kbd>Ctrl+K</kbd>, search for the command and press <kbd>Enter</kbd>.

Enter the path to a PPTX file and press <kbd>Enter</kbd>. The next field gives the slide count. Leave `*` for all slides or type numbers and ranges such as `1, 3-5`. Press <kbd>Enter</kbd> to insert in source order or <kbd>Esc</kbd> to cancel. Pictures, speaker notes and text direction travel with the slides. Undo removes the entire import in one step.

## Insert slides from an outline

Choose **File → Insert slides from outline**, enter the DOCX or UTF-8 TXT path and press <kbd>Enter</kbd>. In Word, use **Heading 1** for each slide title, **Heading 2** for bullets and **Heading 3** for nested bullets. Ordinary paragraphs become bullets. Explicit paragraph direction takes precedence.

In text files, start each title at the left margin. Indent bullets with one tab or four spaces per level. You can also use `# Title`, `## Point` and `### Detail`. The first nonblank line starts a slide. Arabic and English lines can appear together.

## Duplicate a slide

Click **Duplicate slide** at the bottom of the slides pane. The copy is added after the slide.

## Work on several slides

In the slides pane, hold <kbd>Shift</kbd> and click to choose a range, or hold <kbd>Ctrl</kbd> and click to add one slide. You can then move, duplicate, hide, delete, copy or cut them together. Press <kbd>Ctrl+V</kbd> to paste copied slides after the current slide, also in another Shara2e7 window.

## Move a slide

Click **Move slide up** or **Move slide down** at the bottom of the slides pane.

## Hide a slide in the show

Click **Hide slide from the show**. The thumbnail fades, and an icon named **Hidden in the show** appears next to it. The slide stays in the editor, and the show skips it. Click **Show slide in the show** to bring it back.

## Delete a slide

Click **Delete slide**. Shara2e7 does not ask first. If you delete the wrong slide, press <kbd>Ctrl+Z</kbd>. The last slide cannot be deleted.

## Undo and redo

Click **Undo** or **Redo** in the **More** row, or press <kbd>Ctrl+Z</kbd> and <kbd>Ctrl+Y</kbd>. Shara2e7 keeps up to 100 steps, and fewer when the changes are large.

While typing in a field, use <kbd>Ctrl+Z</kbd> to undo typing and <kbd>Ctrl+Y</kbd> or <kbd>Ctrl+Shift+Z</kbd> to redo it. When you move a selection with the arrow keys, one undo reverses the whole sequence until you pause, click or press another key.

## Go to a slide

- Click a thumbnail in the slides pane.
- Use the keys. See [Start here](01-start-here.md#go-from-slide-to-slide).

## Find and replace

Press <kbd>Ctrl+F</kbd>, or click **Find** in the toolbar, and type. Shara2e7 looks in the text of all the slides, in tables and in the notes, also on hidden slides. The places on the slide are marked, and a line says which one you are at, such as **2 of 7**. Find also works when a presentation opens for reading only. Replace is available only while editing.

- Press <kbd>Enter</kbd> or <kbd>F3</kbd> for the next place, and <kbd>Shift+Enter</kbd> or <kbd>Shift+F3</kbd> for the previous one.
- Click **Match case** or **Whole words only** to find less.
- Press <kbd>Esc</kbd> to close the search.

To replace text, press <kbd>Ctrl+H</kbd> and type the new text. **Replace** changes the place you are at and goes to the next one. **Replace all** changes every editable match. One <kbd>Ctrl+Z</kbd> brings them all back. The new text keeps the look of the text it replaces.

Find also looks in chart titles and labels, SmartArt, and text or descriptions stored with pictures. For slides that opened as pictures, it uses the original file’s text. It cannot read letters from pixels. The bar identifies read-only results, and the highlight may cover the whole object or slide. **Replace** skips a read-only result and moves on. **Replace all** reports how many matches changed and how many it skipped. Notes remain editable.

### Arabic text

The search finds a word however it is written: with or without vowel marks or stretched letters, and with any hamza on the alef. So **احمد** also finds **أحمد**. To find only the same spelling, click **Match Arabic marks and letter forms**.

A phrase that goes across a line break is not found.

## Grid

Click **Grid** in the status bar to show a grid over the slide. It helps you line up objects. The grid is not saved with the presentation.

## Organize slides in sections

- Select the first slide of a section. Choose **Sections** above the thumbnails or press <kbd>Shift</kbd>+<kbd>F8</kbd>. Enter a name and choose **Add at current slide**. Earlier slides stay together. Adding at an existing boundary leaves the previous heading empty.
- Use **+** or **−** to expand or collapse a section. This changes only the slide list. The show still includes those slides.
- Choose **…** beside a heading to rename it or move it up or down with all its slides. **Remove section** keeps the slides and merges them into the preceding section, or the next one for the first heading.
- Press <kbd>Tab</kbd> to reach an action and <kbd>Enter</kbd> to apply it. Use Undo and Redo for section edits. Save as PowerPoint to keep names and order.

## Cross out a price or format a unit

- Select the old price. Click the command field, type **Double strikethrough** and press <kbd>Enter</kbd>. Use **Strikethrough** to remove it.
- For m², type m2, select the 2 and press <kbd>Ctrl+Shift+=</kbd>. For H₂O, select the 2 and choose **Subscript** in the command field.
- Search for **underline** to choose a pattern, colour or width. **Words only underline** skips spaces. **Underline in text colour** restores the text colour.
- **Display all caps** and **Display small caps** change how letters look. **Display original case** shows the spelling you typed.
- Letter spacing changes the distance between Latin letters and digits. Joined Arabic letters stay connected. Use <kbd>Ctrl+Z</kbd> to undo and <kbd>Ctrl+Y</kbd> to redo.

## Slide numbers, dates and footers

Open **Slide number, date and footer** on the toolbar or press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>H</kbd> (<kbd>Cmd</kbd>+<kbd>Shift</kbd>+<kbd>H</kbd> on Mac).

- Select **Slide number** to follow the slide’s position when you move it, including in PowerPoint.
- Select **Date** and leave **Update date automatically** on for today’s date. Turn it off and type a date to keep it fixed.
- Select **Footer** and enter the text. Clear any of these options to hide that item.
- Select **Don't show on title slide** to skip slides with the title layout. Those slides still count in the numbering.
- Choose **Apply to this slide** or **Apply to all**. Undo or redo changes for all affected slides in one step.

The Arabic interface uses Arabic-Indic digits and the civil Hijri calendar for automatic dates. Local moon sightings can differ by a day. Use a fixed date if the exact wording matters.

## Change the slide background

Click an empty area of the slide to clear the selection. In the inspector, go to **Slide background**. Use <kbd>Tab</kbd> to move between controls and <kbd>Enter</kbd> or <kbd>Space</kbd> to activate a button.

- Choose a solid colour or open **Background styles**. Enter two colours such as `#173B66` and `#FFFFFF`. For a gradient, choose **Linear** and enter the clockwise angle in degrees, or choose **Radial** and where it begins, then choose **Gradient**. For a pattern, select a preset with the arrow keys and activate the check mark.
- Set **Picture opacity** from 0% (transparent) to 100% (opaque). Choose **Stretch** to fit the slide, **Fill and crop** to preserve proportions and crop the edges, or **Tile** to repeat. Activate the check mark and choose a picture. Changing the writing direction never flips it.
- **Fit current picture** changes the layout without reopening the image. **Change opacity only** updates its opacity. **Change angle only** keeps the gradient colours.
- Changes affect this slide. **Apply background to all slides** copies the fill in one step. Undo restores each previous fill.
- Toggle **Hide background graphics** to hide or show inherited artwork on this slide while keeping the fill.

For the closest match, save as PowerPoint. OpenDocument keeps all gradient colours, but some programs show only the first and the last. It supports basic hatches. Other patterns become a crosshatch. Fill and crop embeds a cropped picture in OpenDocument.

## Turn a presentation right to left or left to right

Open **File** and choose **Turn presentation right to left (RTL)** or **Turn presentation left to right (LTR)**. Both commands are also on the ribbon. The interface language stays the same.

To change only the current slide or selected slides, select their thumbnails. Press <kbd>Ctrl+K</kbd>, type **Turn selected slides**, choose the direction with the arrow keys and press <kbd>Enter</kbd>.

Objects exchange sides, arrows reverse, and pictures and logos move without flipping. Text and lists change direction, centered and justified text keep their alignment, and table columns read from the new side. Repeating the same direction keeps positions in place. Press <kbd>Ctrl+Z</kbd> once to undo the conversion or <kbd>Ctrl+Y</kbd> to redo it.

Turning a slide reverses horizontal push, cover, uncover, wipe, vortex and prism transitions and mirrors motion paths. Vertical transitions and the order and timing of object animations stay the same.

## Add or edit a link

Select words or one object and press <kbd>Ctrl+K</kbd> or choose **Link**. With only a text caret or nothing selected, <kbd>Ctrl+K</kbd> opens the command field.

- Choose **Web, email or file** and enter a web address, an email address or a file path such as ./notes.pdf. A relative path starts in the folder of the saved presentation.
- Choose **Slide number** and enter the destination, or choose the first, last, next or previous slide. A numbered link follows its slide when you reorder the deck.
- Choose **Apply link**. Reopen the dialog to edit it, choose **Follow link** or choose **Remove link**. You can also hold <kbd>Ctrl</kbd> and click the link. Check the address before opening it. Hovering never opens a link.

## Change slide size

Choose **Slide size** or press <kbd>Ctrl+Shift+K</kbd>. Choose Widescreen (16:9), Standard (4:3), 16:10, A4, Letter or Custom. Enter the width and height in pixels from 96 to 5376. **Swap orientation** switches between portrait and landscape.

- **Ensure Fit** keeps the whole slide in view and can leave space along two edges.
- **Maximize** fills the slide and can move content beyond its edges.
- **Keep size** centers the content without scaling it.

Choose **Apply size**. Press <kbd>Ctrl+Z</kbd> once to undo the change across all slides.

## Show the time

Press <kbd>Ctrl+Shift+H</kbd> and select **Date**, **Update date automatically** and **Include time**. Choose **Apply to this slide** or **Apply to all**. In Arabic, automatic dates and slide numbers use Arabic-Indic digits.

## Edit a slide master and its layouts

Open **Slide layout** and choose **Slide Master**, or press <kbd>Ctrl+Alt+7</kbd> from any editor view. Closing Master View returns you to Normal. Use <kbd>Tab</kbd> or <kbd>Shift+Tab</kbd> to move between controls, the arrow keys to select an entry and <kbd>Enter</kbd> to activate a button. The list groups layouts under their master. The status line announces the selected design and changes.

- Select a master to change shared artwork or a layout to change only slides using that layout. Enter a name and choose **New master**, **New layout**, **Rename** or **Duplicate**. A master copy includes its layouts.
- Choose **New object**, select a placeholder or shape, and enter its left edge, top edge, width and height in pixels. Set the six-digit colour and font size, then choose **Add object**. **Two content** divides the box into columns. **Comparison** adds headings too. Select an existing object and choose **Update** or **Remove** to change it. Groups, tables and charts of a design are in the list too. You can rename, move, resize and remove them.
- Enter a full picture path and choose **Add logo** to repeat an image. **Set background** uses the colour field. Individual slide formatting can override a design.
- Choose **Edit on canvas** to work on the design itself. Insert text, shapes, tables and charts, drag objects to move them and pull a handle to resize them. Hold <kbd>Shift</kbd> to choose several, then **Group** them with <kbd>Ctrl+G</kbd>. The arrow keys move the selection by one pixel, or ten with <kbd>Shift</kbd>, and <kbd>Delete</kbd> removes it. With nothing selected you can set a plain, linear or radial background. Every change shows at once on the slides that use the design, in the colours of their layout, and each one can be undone.
- Choose **Mirror for RTL** on a layout to create a copy with reflected placeholders and right-to-left paragraphs. **Apply to slide** links the current slide to the layout. To start with its placeholders, close Master View and choose **Add slide with this layout** in **Slide layout**.
- Reassign slides before deleting their layout or master. Each master needs at least one layout. Use **Undo** or **Redo** to reverse or repeat a change, then **Close Master View** to return to the slide.

PowerPoint saves masters and layouts separately. OpenDocument uses a master page for each layout. Groups, tables and charts of a design are saved for other editors to show, and whole for Shara2e7. Other editors may discard the extra information that groups those pages under one master.

## Arrange slides in Slide Sorter

Click **Slide Sorter** in the status bar or press <kbd>Ctrl+Alt+2</kbd>. Use the arrows to move across the grid or down a row. The first slide is on the right in Arabic. <kbd>Home</kbd> and <kbd>End</kbd> go to the first and last slides.

- <kbd>Shift</kbd>-click or hold <kbd>Shift</kbd> with the arrows to extend or shrink a range.
- <kbd>Ctrl</kbd>-click to toggle a slide. With the keyboard, use <kbd>Ctrl+Arrow</kbd> to move the focus and <kbd>Ctrl+Space</kbd> to toggle the focused slide. <kbd>Ctrl+A</kbd> selects all.
- Drag a selected slide onto another slide to move the selection as a block. Moving forward puts it after the target, moving back puts it before. <kbd>Alt+Arrow</kbd> moves the selection one step.
- Use <kbd>Ctrl+X</kbd>, <kbd>Ctrl+C</kbd> and <kbd>Ctrl+V</kbd> to cut, copy and paste after the last selected slide, including in another open presentation. <kbd>Ctrl+D</kbd> duplicates the selection. <kbd>Delete</kbd> removes it. One slide must remain.
- <kbd>Enter</kbd> opens the focused slide. <kbd>Esc</kbd> or <kbd>Ctrl+Alt+1</kbd> returns to Normal and keeps the selection so you can apply a layout to all selected slides.

## Write in Outline

Press <kbd>Ctrl+Alt+3</kbd>. Select a numbered title or a bullet and type in the field below the preview. <kbd>Up</kbd> and <kbd>Down</kbd> choose a line. Changes appear on the slide as you type.

- Choose **New slide** or press <kbd>Ctrl+M</kbd> to add a title, then press <kbd>Enter</kbd> to add a bullet.
- <kbd>Tab</kbd> demotes a bullet and <kbd>Shift+Tab</kbd> promotes it. There are nine bullet levels.
- <kbd>Alt+Up</kbd> and <kbd>Alt+Down</kbd> move a bullet within its text box or move a title with its entire slide. Choose **Remove bullet** to delete a point.
