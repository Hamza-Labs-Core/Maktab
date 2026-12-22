# Desktop product sites

Run `python scripts/site/apps.py` after changing the copy, template, assets or suite download data. Commit the generated `sites/` trees. Use `python scripts/site/apps.py --check` for a local comparison without network access. The Website downloads workflow installs Playwright and axe-core for the full `python scripts/site/check.py` run. Its screenshots are in `shots/<app>-<width>-<theme>-<lang>.png`.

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

## Screenshot inventory

The shared screenshot library is read-only. Paths below are relative to its app directories. Main images are lossless 1440 × 900 WebP files in `website/assets/ui`. Detail images in `scripts/site/assets` use the same app, language and theme keys. Crop coordinates are left, top, width, height in pixels. The generator reads dimensions from the WebP headers. All screenshots show the corresponding interface language. Sample documents may use another language.

| App | Main windows | Feature details |
| --- | --- | --- |
| Nosos | `editor-{ar-dark,ar-light,en-dark}.png` for the longer report and `kit/editor-en-light.png` | `kit/viewer-{ar-dark,ar-light,en-light}.png` (0,0,1440,500). The populated English dark viewer is missing, so `kit/editor-en-dark.png` (1190,0,250,451) shows paragraph direction. |
| Jadawel | `jadawel-{ar,en}-light.png` and `icons/after/editor-{ar,en}-dark.png`. The smaller sample in dark mode avoids the unreadable total row in the larger one. | `jadawel-ar-dark-command-palette.png` (440,0,560,392). For the other variants use the formatting panel from `kit/light-1440.png`, `kit/english-1440.png` and `icons/after/editor-en-dark.png` (x=0 for Arabic or 992 for English, y=0, 448 × 615). |
| Shara2e7 | `editor-{ar,en}-{dark,light}.png` with the Cities on Water sample | `viewer-ar-{dark,light}.png` and the speaker notes panel from `kit/english-{dark,light}-1440.png` (1190,0,250,368). No populated English viewer pair was available. The strip uses rendered slides from [the app's docs](https://github.com/Hamza-Labs-Core/Shara2e7/tree/v0.1.7/docs) named arabic-slide, english-slide, pptx-table and pptx-text. |
| Rosoom | `kit/editor-{dark,light,english-dark,english}.png` | `icons/after/editor-{ar,en}-{dark,light}.png` shapes panel (x=1120 for Arabic or 0 for English, y=0, 320 × 480). |
| Wathaeq | `kit-0.3/after-{ar,en}-{dark,light}.png` with a sample PDF of placeholder lines | `kit-0.3/after-{ar,en}-{dark,light}-organize.png` (x=0 for Arabic or 1140 for English, y=0, 300 × 900). Only the organizer panel is shown because the adjacent canvas is empty. |

The four existing Bareed images match Bareed’s website files inbox-ar, calendar-ar, rules and inbox-light byte for byte. The app marks in `website/icons` match the app repositories’ `assets/logo.svg` files. The accents come from the suite’s CSS. Bareed’s website supplies the Slint badge. Each site includes the suite's Alexandria Arabic subset, [Roboto Latin variable](https://cdn.jsdelivr.net/fontsource/fonts/roboto:vf@latest/latin-wght-normal.woff2) and both OFL notices.
