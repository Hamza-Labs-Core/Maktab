# Desktop product sites

Run `python scripts/site/apps.py` after changing the copy, template, assets or suite download data. Commit the generated `website/` and `sites/` files. The home page uses the same shell, stylesheet, script and platform cards. Run `python scripts/site/downloads.py` to update only the marked download blocks in the existing home page. Use `python scripts/site/apps.py --check` for a local comparison without network access. The Website downloads workflow installs Playwright and axe-core for the full `python scripts/site/check.py` run. Its screenshots are in `shots/<app>-<width>-<theme>-<lang>.png`.

Each directory is a standalone Workers static site. Pushes to main publish changed directories. Manual deployment on main republishes all sites. Download refresh reads the same manifest as the suite and regenerates the sites before verification and again on the branch that proposes the change.

## Copy and image sources

The release notes identify the published builds. Most of these notes describe the updater. The tagged desktop code and README establish the editing and file support below.

- **Nosos** [v0.1.7](https://github.com/Hamza-Labs-Core/Nosos/releases/tag/v0.1.7). The [editing guide](https://github.com/Hamza-Labs-Core/Nosos/blob/v0.1.7/README.md#editing), [controls](https://github.com/Hamza-Labs-Core/Nosos/blob/v0.1.7/nosos-slint/ui/editor.slint) and [editor](https://github.com/Hamza-Labs-Core/Nosos/blob/v0.1.7/nosos-slint/src/editor.rs) cover DOCX and ODT, text formatting, 2×2 tables, F12, DOCX saves, text exports and independent paragraph direction. ODT conversion has limits.
- **Jadawel** [v0.1.8](https://github.com/Hamza-Labs-Core/Jadawel/releases/tag/v0.1.8). The [desktop guide](https://github.com/Hamza-Labs-Core/Jadawel/blob/v0.1.8/README.md#desktop-editor) and [editor](https://github.com/Hamza-Labs-Core/Jadawel/blob/v0.1.8/crates/jadawel-slint/src/editor.rs) cover the formula bar, frozen panes, independent sheet direction, XLSX copies and CSV or TSV export of active sheet values.
- **Shara2e7** [v0.1.7](https://github.com/Hamza-Labs-Core/Shara2e7/releases/tag/v0.1.7). The [presentation guide](https://github.com/Hamza-Labs-Core/Shara2e7/blob/v0.1.7/README.md#edit-a-presentation), [controls](https://github.com/Hamza-Labs-Core/Shara2e7/blob/v0.1.7/slint/src/editor.slint) and [editor](https://github.com/Hamza-Labs-Core/Shara2e7/blob/v0.1.7/slint/src/editor.rs) cover slide layouts, resizing, RTL text, F5 and presenter notes, PPTX copies and picture-based import of ODP or unsupported slides.
- **Rosoom** [v0.1.5](https://github.com/Hamza-Labs-Core/Rosoom/releases/tag/v0.1.5). The [desktop guide](https://github.com/Hamza-Labs-Core/Rosoom/blob/v0.1.5/README.md#desktop-editor) and [editor](https://github.com/Hamza-Labs-Core/Rosoom/blob/v0.1.5/rosoom-slint/src/editor.rs) cover shapes, connectors, alignment, mixed-direction labels, supported draw.io diagrams, new .drawio files and single-page SVG and PNG export.
- **Wathaeq** [v0.1.7](https://github.com/Hamza-Labs-Core/Wathaeq/releases/tag/v0.1.7). The [README](https://github.com/Hamza-Labs-Core/Wathaeq/blob/v0.1.7/README.md#roadmap) describes milestones. The [viewer](https://github.com/Hamza-Labs-Core/Wathaeq/blob/v0.1.7/wathaeq-slint/ui/viewer.slint), [callbacks](https://github.com/Hamza-Labs-Core/Wathaeq/blob/v0.1.7/wathaeq-slint/src/lib.rs) and [desktop save handler](https://github.com/Hamza-Labs-Core/Wathaeq/blob/v0.1.7/wathaeq/src/main.rs) implement thumbnails, zoom, Arabic search and controls, rotation and PDF copy saving.

## Additional release evidence

The table links the startup paths for opening local files without an account and the in-app update controllers. These are separate flows. You can work on local files offline. Fetching an update needs a connection. Each repository's LICENSE at the listed tag contains the Mozilla Public License 2.0.

| App | Local file handling | In-app updates | License |
| --- | --- | --- | --- |
| Nosos | [Startup](https://github.com/Hamza-Labs-Core/Nosos/blob/v0.1.7/nosos/src/main.rs) | [Update controller](https://github.com/Hamza-Labs-Core/Nosos/blob/v0.1.7/nosos-slint/src/update.rs) | [MPL-2.0](https://github.com/Hamza-Labs-Core/Nosos/blob/v0.1.7/LICENSE) |
| Jadawel | [Startup](https://github.com/Hamza-Labs-Core/Jadawel/blob/v0.1.8/crates/jadawel/src/main.rs) | [Update controller](https://github.com/Hamza-Labs-Core/Jadawel/blob/v0.1.8/crates/jadawel-slint/src/update.rs) | [MPL-2.0](https://github.com/Hamza-Labs-Core/Jadawel/blob/v0.1.8/LICENSE) |
| Shara2e7 | [Startup](https://github.com/Hamza-Labs-Core/Shara2e7/blob/v0.1.7/viewer/src/main.rs) | [Update controller](https://github.com/Hamza-Labs-Core/Shara2e7/blob/v0.1.7/slint/src/update.rs) | [MPL-2.0](https://github.com/Hamza-Labs-Core/Shara2e7/blob/v0.1.7/LICENSE) |
| Rosoom | [Startup](https://github.com/Hamza-Labs-Core/Rosoom/blob/v0.1.5/rosoom-slint/src/bin/rosoom/main.rs) | [Update controller](https://github.com/Hamza-Labs-Core/Rosoom/blob/v0.1.5/rosoom-slint/src/update.rs) | [MPL-2.0](https://github.com/Hamza-Labs-Core/Rosoom/blob/v0.1.5/LICENSE) |
| Wathaeq | [Startup](https://github.com/Hamza-Labs-Core/Wathaeq/blob/v0.1.7/wathaeq/src/main.rs) | [Update controller](https://github.com/Hamza-Labs-Core/Wathaeq/blob/v0.1.7/wathaeq-slint/src/update.rs) | [MPL-2.0](https://github.com/Hamza-Labs-Core/Wathaeq/blob/v0.1.7/LICENSE) |


- Nosos navigation uses the outline and page thumbnails described in the editing guide.
- Jadawel's [number formats](https://github.com/Hamza-Labs-Core/Jadawel/blob/v0.1.8/crates/jadawel-core/src/numfmt.rs) include Umm al-Qura. The [editor controls](https://github.com/Hamza-Labs-Core/Jadawel/blob/v0.1.8/crates/jadawel-slint/ui/editor.slint) open the command palette and set cell formatting.
- Shara2e7's presentation guide covers skipping hidden slides and starting at the current slide. Rosoom's desktop guide covers line labels and keyboard tools.
- Wathaeq's organizer callbacks apply text watermarks and a visible crop rectangle. Its desktop save handler protects contributing files, handles naming collisions and writes a separate PDF. The page avoids promising that cropping removes underlying text.

## Refresh the five app windows

Run `python -B scripts/site/pictures.py` from the repository root with Pillow installed and GitHub CLI authenticated for Actions artifact reads. It fetches the latest unexpired `<slug>-website` artifact per app. Add `--artifact Nosos=123` for a specific artifact ID, repeating the option to pin more apps. Use `--check` to download and validate without changing the checkout.

Each archive must contain exactly one 1440 × 900 editor PNG for each combination of Arabic and English with dark and light themes, e.g. `editor-ar-dark.png`. Wathaeq uses `viewer-` for the full contract, including the signature lines. The importer checks dimensions and theme brightness, crops the regions in `crops.py` and encodes lossless WebP. It validates the complete set before writing any files. Limits are 900 KiB per window and 300 KiB per crop. It regenerates the six sites, leaving Bareed’s separate captures alone.

Review the output against the captions and alt text before publication. A new sample may move a control or illustrate a different task. The finished-work crops show the report, populated spreadsheet cells, slide, approval diagram and contract. The first import adds the four `assets/hero` files and activates the sample captions in `apps.py`. Nosos uses a 760 × 504 crop for the desktop opening and a 464 × 238 crop aligned to the reading edge on phones. The app site retains the full window. For paper and slide crops the browser compares every pixel with the corresponding region of the verified window, so white paper and dark slide artwork remain unchanged in either mode. Run `python -B scripts/site/check.py` and inspect the generated screenshots after the refresh.

## Current placeholder inventory

The shared screenshot library is read-only. Paths below are relative to its app directories. Main images are lossless WebP files, 1440 × 900 before cropping, in `website/assets/ui`. Detail images in `scripts/site/assets` use the same app, language and theme keys. Crop coordinates are left, top, width, height in pixels. The generator reads dimensions from the WebP headers. The interface follows the page language. Sample documents may use another language.

| App | Main windows | Feature details |
| --- | --- | --- |
| Nosos | `editor-{ar-dark,ar-light,en-dark}.png` and `kit/editor-en-light.png` | Paragraph panel from the main window (x=0 Arabic, 1190 English, y=0, 245 × 334). |
| Jadawel | `jadawel-{ar,en}-{dark,light}.png` (x=384 Arabic, 412 English, y=112, 757 × 168) | Columns A and B from the original capture (x=803 Arabic, 831 English, y=93, 338 × 187). |
| Shara2e7 | `editor-{ar,en}-{dark,light}.png` with Cities on Water, excluding the empty notes panel (x=244 Arabic or 0 English, y=0, 1196 × 900) | Arabic title and list with toolbar from the original capture (x=250 Arabic or 290 English, y=0, 900 × 735). |
| Rosoom | `kit/editor-{dark,light,english-dark,english}.png` | Decision branches from the main window (312,307,379,398). |
| Wathaeq | `wathaeq-{ar,en}-{dark,light}.png` (0,90,1440,740) | Watermark controls from `kit-0.3/after-{ar,en}-{dark,light}-organize.png` (x=0 Arabic, 1140 English, y=0, 300 × 420). |
| Bareed | Message list and reading pane from the website’s demo inbox. English uses `inbox.png` and `inbox-light.png` (417,238,1351,313). Arabic uses `inbox-ar.png` (2,248,1350,347). The crops exclude addresses and account details. | No Arabic dark capture. Omit the picture in that combination. |

The Nosos task tab on narrow screens uses a toolbar crop in `scripts/site/assets/extra/` (x=748 Arabic or 342 English, y=0, 380 × 336). This keeps the direction controls visible above the report. The Nosos download section shows the paragraph panel.

Replace main images in `website/assets/ui/` and close-ups in `scripts/site/assets/` and its `extra/` directory. Keep lossless WebP and the same filenames. Run the generator to copy the crops and update image dimensions. Check both languages at phone and desktop sizes before publishing.

The check measures mean luma on a 0–255 scale. Dark captures must fall below 70 and light captures above 200. For document and slide windows it samples the top 80 pixels of the toolbar, or the 85 × 34 outer corner of the PDF sidebar containing its tabs. Paper and slides retain their actual colours. The same toolbar sample applies to the Nosos phone preview and slide close-ups. Other pictures are measured in full. Update the sample coordinates when controls move.

`measure.js` checks computed text, link and boundary colours against the nearest opaque background, including selected tabs. App marks are decorative beside visible names. Screenshot contents are checked separately from page contrast. The browser suite exercises both languages, both themes and widths from 360 to 1920 pixels. Set `AXE_PATH` to override the location of axe.min.js.

## Timing comparisons

`measurements.json` holds the reviewed public summary values, the report revision and the link to the report on main. Use the largest synthetic file for each editor. Keep the first-sample flag for results at the sampling limit. The PNG export is a separate job, so it has its own method line. Store times in milliseconds. Headings and rows show exact seconds, including three decimal places when needed for the export times. Each app uses a linear scale from zero to its largest time, including both jobs on the PDF page.

After changing the data, regenerate the sites and run the full check. It compares each rendered program, workload and time against the data, checks visible method text and disclosure links, and measures the bars in both directions. Publish only when the linked report is available on main.
