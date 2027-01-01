# Present

You can present the presentation as it is now, with or without unsaved changes.

## Start the show

- Press <kbd>F5</kbd> or click **Present** to start from the first slide.
- Press <kbd>Shift+F5</kbd> to start from the current slide.

A second window, the audience window, shows the slides. With a second monitor, it opens full screen there. With one monitor, it opens as a separate window that you can move and make larger.

### Choose the audience display

With more than one display, you can say which one the audience sees. Press <kbd>Ctrl+F5</kbd> and choose it under **Audience display**. The list shows the number and size of each display and marks the primary one, like **Display 1 (1920×1080) — Primary**. **Automatic** uses a display other than the one with the presenter view.

You can also change it during the show, in the list below the presenter buttons. The slides move there at once. Shara2e7 remembers your choice for the next show. If that display is not connected, the show opens on another one and a line in the presenter view says so. A display that has moved on the desktop, or a different one in its place, counts as new, so choose it again.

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
- Press <kbd>X</kbd> to erase part of a stroke. With a drawing tool active, use the arrows to move the pen and <kbd>Space</kbd> to start and stop drawing. Press <kbd>T</kbd> to turn the last drawing into a shape, <kbd>Z</kbd> to undo or <kbd>Y</kbd> to redo.
- Save the presentation as PPTX to keep the strokes as editable ink and converted drawings as shapes. You can undo the whole set of marks together after the show. The laser dot is never saved.

## End the show

Press <kbd>Esc</kbd> or <kbd>F5</kbd>, or click **End show**. Closing the audience window ends the show too.

## If the show does not start

A line says **Presentation failed. Check that a slide is visible.** This happens when every slide is hidden. Show at least one slide. See [Edit slides](03-edit-slides.md#hide-a-slide-in-the-show).

## Add transitions and animations

Press <kbd>Ctrl+Shift+F5</kbd> to open transitions and animations.

- A transition brings the slide in. Choose it on the transition tab. **Push** moves both slides, **Cover** slides the new one over the old one, and **Uncover** pulls the old one away. Choose the side it comes from. Cover and Uncover can also use the corners.
- An animation belongs to the selected object. Choose **Entrance**, **Emphasis**, **Exit** or **Path**, then the effect, such as **Zoom**, **Spin** or **Shrink out**. Fly and Wipe effects have a direction too.
- Choose **Preview** to see the result. Animations you do not change stay as they were in a PowerPoint file.

OpenDocument keeps the transitions except Morph, Vortex and Prism. A message says so before you save.

## Run an unattended show

Select a slide and choose **Set up show** (<kbd>Ctrl+F5</kbd>). Enter seconds such as `4.5` for this slide and choose **Apply**. A blank time waits for manual navigation. Repeat for each slide, or rehearse once. **Use timings** lets you switch back to manual playback without deleting the times.

Leave **Slides** blank for all slides, enter a range such as `2-5`, or enter an existing PowerPoint custom show ID such as `#0`. Hidden slides are skipped. **Loop until stopped** returns to the first selected slide. **Kiosk** blocks manual navigation. Give every selected slide a time and enable **Use timings** before turning on kiosk mode. Press <kbd>Esc</kbd> to exit.

Use **Without animation** to show all objects at once. PowerPoint uses the saved narration and animation switches and pen colour (six hexadecimal digits such as `FF0000` for red). A slide with mouse advance disabled ignores audience clicks.

## Rehearse timings

Choose **Set up show** and **Rehearse timings**. Advance at your own pace. The presenter shows the current slide time and total time. In the presenter window, press <kbd>P</kbd> to pause or resume both clocks and <kbd>R</kbd> to restart the current slide clock. On the last slide press <kbd>S</kbd> or choose **Save timings**. This enables timed playback and updates the slides you visited. Undo reverses the recording in one step. <kbd>Esc</kbd> discards the rehearsal. Save the presentation to keep the changes in the PPTX file.

## Custom shows

1. Press <kbd>Ctrl+F5</kbd> and choose **Custom shows…**. Choose **New** and enter a unique name.
2. Enter slide numbers in playback order. For example, `3, 1, 3` starts on slide 3 and returns to it after slide 1. Hidden slides are skipped.
3. Choose **Save** to keep the list, or **Save and present** to make it the selection for <kbd>F5</kbd> and start it. Save the presentation to keep the shows in the PPTX file.

Use **Previous** and **Next** to find a show. Change its name or numbers and save, or choose **Delete**. Close the panel to undo or redo. Moving slides preserves the selection. New slides stay out until added, and deleting a slide removes every occurrence.

Use <kbd>Tab</kbd> and <kbd>Shift+Tab</kbd> to move between controls. During playback, click a PowerPoint custom-show link or press <kbd>Tab</kbd> to hear its name and <kbd>Enter</kbd> to start that show. To return to the full deck, clear **Slides** in **Set up show** and choose **Apply**.

## Transitions and animations

Select an object and open **Motion** with <kbd>Ctrl+Shift+F5</kbd>. The **Animation timing** pane lists the steps on this slide. Each entry gives its order, object, start, length, delay and any trigger. Use <kbd>Tab</kbd> to reach a control, arrow keys to choose a value and <kbd>Space</kbd> to activate a button.

Choose an effect and a phase. **On click** waits for the next advance. **With previous** starts when the previous effect starts. **After previous** waits for that effect to finish. Set the length and delay in milliseconds, then choose **Add**. For example, a delay of 500 waits half a second after the chosen start.

Choose **All at once**, **By paragraph** or **By word** for text. Arabic words keep their connected letters and vowel marks together, including when the formatting changes within a word.

Drag a step up or down, or select it with **Previous** and **Next** and press <kbd>Alt+Up</kbd> or <kbd>Alt+Down</kbd>. The pane announces the selected step. Use **Update** to save changes or **Remove** to delete it. To copy the listed object's sequence, choose another object as the destination and press **Animation Painter**. This replaces the destination's animations. Close the pane and use <kbd>Ctrl+Z</kbd> to undo.

## Paths and triggers

Choose **Line**, **Arc**, **Turn** or **Loop** to move an object. For **Custom path**, choose **Edit path on canvas** and click to place successive points. The dot marks the object's centre. **Clear** starts again. You can also type a path in the field. Start with M 0 0, use L for a straight segment or C for a curve and end with E. Coordinates are fractions of slide width and height. For example, M 0 0 L 0.25 0 E moves a quarter of the slide to the right. Choose **Use path**, then **Add** or **Update**.

To reveal an answer from a button, select the answer before opening the pane. Set **Trigger on click of** to the button and add an entrance effect. During the show click the button, or press <kbd>Tab</kbd> until you hear the trigger and press <kbd>Enter</kbd>. Other advances skip triggered steps.

## Morph and slide transitions

Open **Motion** and choose **Slide transition**. Select an effect, direction and duration, then **Apply** or **Apply to all**. Choose **None** to clear a transition. One undo restores the earlier settings across all slides.

For **Morph**, duplicate a slide and move, rotate, resize or recolour objects on the copy. Apply Morph to the copy and start the show on the preceding slide. Matching names beginning with two exclamation marks, such as !!Title, take priority over object numbers. **Vortex** and **Prism** also work between slides.

## Slide, Section and Summary Zoom

Open **Motion** and choose **Slide Zoom**. Choose a type and destination. **Slide Zoom** opens one slide. **Section Zoom** starts at a section's first slide. **Summary Zoom** adds a section thumbnail, or choose **Insert all sections** to make a grid. Create sections with <kbd>Shift+F8</kbd> first.

Choose **Return to Zoom** to come back after the destination slide or the last slide of the section. Choose **Insert Zoom** and position the thumbnail like a picture. To change the destination or return behaviour, select the thumbnail, reopen the pane and choose **Update selected**.

Choose **Preview** to start here. Click a thumbnail or use <kbd>Tab</kbd> and <kbd>Enter</kbd>. Advance through the destination to return. Press <kbd>Esc</kbd> to end the show. System reduced motion skips the movement while keeping click order, destinations and returns.

Save as PowerPoint to keep these effects. OpenDocument supports a subset of transitions and approximate speeds. Complex PowerPoint effects may look different here. Editing the animation list replaces the slide’s original timing tree with the supported steps.

## Play a clip during a show

Click a video or sound icon or press <kbd>V</kbd> to play or pause. With several clips, press <kbd>T</kbd> to select the next one. While a drawing tool is active, <kbd>T</kbd> turns ink into a shape instead. A hidden icon can still be played by keyboard. Use the presenter controls or move the pointer to the bottom of the audience window to scrub, change volume or stop. The screen reader announces playback changes and captions.

Press <kbd>C</kbd> to toggle captions. A looping clip repeats the trimmed part. With playback across slides, the sound and captions continue after the picture leaves the screen. Stopping playback or ending the show stops the sound.

## Record a presentation

Open **File** or press <kbd>Ctrl+K</kbd>. Choose **Record presentation with voice** or **Record voice and audience screen**. Allow microphone access. On Linux, install alsa-utils for microphone recording and playback. Recording starts with the first slide of the selected show. The screen option also records the audience window, including ink and the pointer. Other windows and the presenter’s notes stay private.

Advance with <kbd>Space</kbd> or the arrow keys. Press <kbd>P</kbd> to pause or resume and <kbd>R</kbd> to restart the current take. Returning to a slide replaces its earlier take. Press <kbd>S</kbd> to keep the visited slides or <kbd>Esc</kbd> to discard this session. Undo reverses a saved recording in one step.

Save as PowerPoint to keep slide timings, embedded WAV narration and any audience clips. The deck has 24 MB for new media. If you reach the limit, shorten the recording or use voice alone. Choose **Without narration** in **Set up show** to skip playback of the recording.

To show a subtitle, start a separate line in the speaker notes with CC: followed by the caption. You can also use ترجمة: for Arabic. Only the first marked line appears. Keep it short enough for two lines on screen.
