# Present

You can present the presentation as it is now, with or without unsaved changes.

## Start the show

- Press <kbd>F5</kbd> or click **Present** to start from the first slide.
- Press <kbd>Shift+F5</kbd> to start from the current slide.

A second window, the audience window, shows the slides. With a second monitor, it opens full screen there. With one monitor, it opens as a separate window that you can move and make larger.

Your first window turns into the presenter view. It shows:

- **End show**, **Previous slide** and **Next slide**;
- the time since the start, like `12:05`;
- the current slide number and the total;
- a preview of the next slide, or **End of show**;
- the speaker notes of the current slide.

## Move through the show

- Click the audience window to go to the next slide.
- In the presenter view, click **Next slide** or **Previous slide**.
- Or press <kbd>→</kbd>, <kbd>↓</kbd>, <kbd>Page Down</kbd>, <kbd>Enter</kbd> or <kbd>Space</kbd>.
- Press <kbd>←</kbd>, <kbd>↑</kbd> or <kbd>Page Up</kbd> for the slide before.
- In the audience window, <kbd>N</kbd> and <kbd>P</kbd> also go to the next slide and the one before.
- Press <kbd>Home</kbd> and <kbd>End</kbd> for the first and the last slide.

Hidden slides are skipped. To follow a link, click it on the slide in the presenter view. With drawing tools off at normal size, a click on the audience slide advances the show when click advance is enabled.

## Jump to a slide

In either window, type a slide number and press <kbd>Enter</kbd>. Arabic digits work too. Press <kbd>Esc</kbd> to cancel the number. Only slides in the current show are available.

- Press <kbd>G</kbd> or choose **Grid** to see six slides at a time. Click a thumbnail or use the arrows and <kbd>Enter</kbd>. Use <kbd>Page Down</kbd> and <kbd>Page Up</kbd> to move between pages. Press <kbd>G</kbd> or <kbd>Esc</kbd> to close the grid.
- Choose **RTL arrows** or press <kbd>D</kbd> to make the left arrow go forward and the right arrow go back. Press <kbd>D</kbd> again to switch back. The choice lasts for this editor window. <kbd>Page Down</kbd> still goes forward.

## Point, draw and zoom

These shortcuts work in both windows. The audience sees the same marks, grid and zoom as the presenter.

- Press <kbd>B</kbd> or <kbd>.</kbd> for a black screen, or <kbd>W</kbd> or <kbd>,</kbd> for white. Repeat to reveal the slide.
- Press <kbd>L</kbd> and move the pointer to show a laser dot. Press <kbd>I</kbd> to draw with the pen, <kbd>H</kbd> to highlight or <kbd>E</kbd> to erase a whole stroke. Drag on the slide. Press the same key again to stop using that tool.
- Press <kbd>+</kbd> to zoom in and drag to pan. Press <kbd>−</kbd> to zoom out. Changing slides restores the full view.
- Ink stays on its slide until the show ends. To keep it, turn on **Keep ink** with <kbd>K</kbd> before ending the show. Press <kbd>K</kbd> again to discard it on exit. Read-only shows always discard ink.
- Save the presentation to include the marks in the PPTX. PowerPoint shows one transparent picture per marked slide. You can undo all the pictures together in the editor. The laser dot is never saved.

## End the show

Press <kbd>Esc</kbd> or <kbd>F5</kbd>, or click **End show**. Closing the audience window ends the show too.

## If the show does not start

A line says **Presentation failed. Check that a slide is visible.** This happens when every slide is hidden. Show at least one slide. See [Edit slides](03-edit-slides.md#hide-a-slide-in-the-show).

## Run an unattended show

Select a slide and choose **Set up show** (<kbd>Ctrl+F5</kbd>). Enter seconds such as `4.5` for this slide and choose **Apply**. A blank time waits for manual navigation. Repeat for each slide, or rehearse once. **Use timings** lets you switch back to manual playback without deleting the times.

Leave **Slides** blank for all slides, enter a range such as `2-5`, or enter an existing PowerPoint custom show ID such as `#0`. Hidden slides are skipped. **Loop until stopped** returns to the first selected slide. **Kiosk** blocks manual navigation. Give every selected slide a time and enable **Use timings** before turning on kiosk mode. Press <kbd>Esc</kbd> to exit.

The presenter shows static slides. PowerPoint uses the saved narration and animation switches and pen colour (six hexadecimal digits such as `FF0000` for red). A slide with mouse advance disabled ignores audience clicks.

## Rehearse timings

Choose **Set up show** and **Rehearse timings**. Advance at your own pace. The presenter shows the current slide time and total time. In the presenter window, press <kbd>P</kbd> to pause or resume both clocks and <kbd>R</kbd> to restart the current slide clock. On the last slide press <kbd>S</kbd> or choose **Save timings**. This enables timed playback and updates the slides you visited. Undo reverses the recording in one step. <kbd>Esc</kbd> discards the rehearsal. Save the presentation to keep the changes in the PPTX file.

## Custom shows

1. Press <kbd>Ctrl+F5</kbd> and choose **Custom shows…**. Choose **New** and enter a unique name.
2. Enter slide numbers in playback order. For example, `3, 1, 3` starts on slide 3 and returns to it after slide 1. Hidden slides are skipped.
3. Choose **Save** to keep the list, or **Save and present** to make it the selection for <kbd>F5</kbd> and start it. Save the presentation to keep the shows in the PPTX file.

Use **Previous** and **Next** to find a show. Change its name or numbers and save, or choose **Delete**. Close the panel to undo or redo. Moving slides preserves the selection. New slides stay out until added, and deleting a slide removes every occurrence.

Use <kbd>Tab</kbd> and <kbd>Shift+Tab</kbd> to move between controls. During playback, click a PowerPoint custom-show link or press <kbd>Tab</kbd> to hear its name and <kbd>Enter</kbd> to start that show. To return to the full deck, clear **Slides** in **Set up show** and choose **Apply**.
